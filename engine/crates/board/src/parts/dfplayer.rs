//! DFPlayer Mini, an MP3 player told what to do over a serial line (FN-M16P data sheet V1.0,
//! Flyron, and the manual of the DFPlayer Mini).
//!
//! The card in it is made up: files 1 and 2 in the root, in folder 01 and in folder MP3, each a
//! short tone of its own pitch, no MP3. Loudness goes in straight lines with the volume. Not
//! modelled: the equalizer's sound, the buttons on ADKEY and IO, and USB.

use super::{Spec, boxed};
use crate::bus::{PushPull, UartRx};
use crate::design::{NodeId, Part};
use crate::device::{Build, Context, Device, ElId, ElementDef, Limit, Seen};
use serde_json::{Value, json};
use silicon::chip::Severity;
use silicon::time::{MS, Ps, SEC};
use std::collections::VecDeque;
use std::f64::consts::TAU;

pub(super) fn make(spec: &Spec, _part: &Part) -> Option<Result<Box<dyn Device>, String>> {
    match spec.kind.as_str() {
        "dfplayer" => boxed(DfPlayer::new(spec)),
        _ => None,
    }
}

const BIT: Ps = SEC / 9600;
const RATE: u64 = 48_000;
/// The other sources than the card cannot be put in.
const CARD: u8 = 2;
/// After the choice of a source it takes no command for so long (manual).
const CHOOSING: Ps = 200 * MS;
/// Peak of the tones in the files, of full scale. Own choice.
const TONE: f64 = 0.5;
const OFF_OHMS: f64 = 1e6;
/// Each speaker output. Own choice.
const SPEAKER_OHMS: f64 = 0.2;

const RECEIVE: u32 = 0;
const SEND: u32 = 1;
const PLAY: u32 = 2;
const LOOK: u32 = 3;
/// And from here on one for each start, so that an old one does not count.
const BOOT: u32 = 4;

/// Error numbers of the data sheet, section 3.5.4.
const BUSY: u16 = 1;
const ASLEEP: u16 = 2;
const FRAME: u16 = 3;
const CHECKSUM: u16 = 4;
const RANGE: u16 = 5;
const MISSING: u16 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Root,
    Folder(u8),
    Mp3,
}

impl Place {
    fn words(self) -> String {
        match self {
            Self::Root => "the root".into(),
            Self::Folder(folder) => format!("folder {folder:02}"),
            Self::Mp3 => "folder MP3".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Playback {
    Off,
    Boot,
    Stopped,
    Playing,
    Paused,
    Sleeping,
}

/// What reset puts back.
struct Settings {
    source: u8,
    volume: u8,
    equalizer: u8,
    converter: bool,
    enabled: bool,
    gain: u8,
    current: u16,
    place: Place,
    /// Pitch of the file at work, and how many samples of it were played.
    hertz: Option<f64>,
    position: u64,
    completed: Option<u16>,
    repeat: bool,
    all: bool,
    folder: bool,
}

impl Settings {
    fn new() -> Self {
        Self {
            source: CARD,
            volume: 30,
            equalizer: 0,
            converter: true,
            enabled: true,
            gain: 31,
            current: 1,
            place: Place::Root,
            hertz: None,
            position: 0,
            completed: None,
            repeat: false,
            all: false,
            folder: false,
        }
    }
}

struct DfPlayer {
    spec: Spec,
    name: String,
    supply: NodeId,
    ground: NodeId,
    /// The 3.3 V inside.
    logic: ElId,
    load: ElId,
    receive: NodeId,
    high: bool,
    transmit: PushPull,
    busy: PushPull,
    /// Both speaker outputs, then the right and the left line output.
    sources: [ElId; 4],
    outputs: [ElId; 4],
    amps: f64,
    receiver: UartRx,
    got: Vec<u8>,
    bits: VecDeque<bool>,
    sending: bool,
    card: bool,
    round: u32,
    ready: bool,
    choosing: Ps,
    playback: Playback,
    playing: bool,
    now: Settings,
}

/// The ten bytes of a message: the checksum is the negative sum of the six in the middle.
fn frame(command: u8, value: u16) -> [u8; 10] {
    let [high, low] = value.to_be_bytes();
    let mut frame = [0x7e, 0xff, 0x06, command, 0, high, low, 0, 0, 0xef];
    [frame[7], frame[8]] = checksum(&frame).to_be_bytes();
    frame
}

fn checksum(frame: &[u8; 10]) -> u16 {
    let sum: u16 = frame[1..7].iter().map(|&byte| u16::from(byte)).sum();
    sum.wrapping_neg()
}

type Answer = Result<Option<u16>, ()>;

impl DfPlayer {
    fn new(spec: &Spec) -> Self {
        Self {
            spec: spec.clone(),
            name: String::new(),
            supply: 0,
            ground: 0,
            logic: 0,
            load: 0,
            receive: 0,
            high: false,
            transmit: PushPull::default(),
            busy: PushPull::default(),
            sources: [0; 4],
            outputs: [0; 4],
            amps: 0.0,
            receiver: UartRx::at(9600),
            got: Vec::new(),
            bits: VecDeque::new(),
            sending: false,
            card: true,
            round: BOOT,
            ready: false,
            choosing: 0,
            playback: Playback::Off,
            playing: false,
            now: Settings::new(),
        }
    }

    fn supplied(&self, context: &Context) -> f64 {
        context.volts(self.supply) - context.volts(self.ground)
    }

    /// The pitch of a file, if it is on the card.
    fn file(&self, place: Place, number: u16) -> Option<f64> {
        if !self.card || self.now.source != CARD {
            return None;
        }
        Some(match (place, number) {
            (Place::Root, 1) => 440.0,
            (Place::Root, 2) => 660.0,
            (Place::Folder(1), 1) => 880.0,
            (Place::Folder(1), 2) => 990.0,
            (Place::Mp3, 1) => 523.25,
            (Place::Mp3, 2) => 659.25,
            _ => return None,
        })
    }

    fn enter(&mut self, context: &mut Context, playback: Playback) {
        self.playback = playback;
        let on = playback != Playback::Off;
        self.busy.drive(context, on.then_some(playback != Playback::Playing));
        if playback == Playback::Playing {
            if !std::mem::replace(&mut self.playing, true) {
                context.timer(PLAY, SEC / RATE as Ps);
            }
        } else {
            self.sound(context, 0.0);
        }
    }

    /// Sets the outputs for a sample from -1 to 1.
    fn sound(&mut self, context: &mut Context, sample: f64) {
        let supply = self.supplied(context).max(0.0);
        let now = &self.now;
        let sample = if now.converter {
            sample * f64::from(now.volume) / 30.0
        } else {
            0.0
        };
        let line = if now.enabled {
            sample * f64::from(now.gain) / 31.0
        } else {
            0.0
        };
        // Full scale is 3 W into 4 ohm at 5 V, a peak of 4.9 V between the outputs.
        let swing = sample * 0.98 * supply;
        // Assumed: 1 V peak around half of the 3.3 V at the line outputs.
        let volts = match self.playback {
            Playback::Off => [0.0; 4],
            _ => [(supply + swing) / 2.0, (supply - swing) / 2.0, 1.65 + line, 1.65 + line],
        };
        let out = self.outputs.map(|output| context.amps(output));
        let watts = volts[0] * out[0] + volts[1] * out[1];
        for (source, volts) in self.sources.iter().zip(volts) {
            context.voltage(*source, volts);
        }
        // Manual: 20 mA while it waits.
        let idle = match self.playback {
            Playback::Off => 0.0,
            _ => self.spec.num("iq", 20e-3),
        };
        let playing = self.playback == Playback::Playing;
        let amps = idle + if playing { watts.max(0.0) / supply.max(1.0) } else { 0.0 };
        // The capacitors at the supply even out the sound.
        let amps = self.amps + (amps - self.amps) * if playing { 0.01 } else { 1.0 };
        if (amps - self.amps).abs() > 1e-5 {
            self.amps = amps;
            context.current(self.load, amps);
        }
    }

    fn start(&mut self, context: &mut Context) {
        self.now = Settings::new();
        self.ready = false;
        self.choosing = 0;
        self.got.clear();
        self.enter(context, Playback::Boot);
        self.round += 1;
        let startup = self.spec.num("startup", 1.0) * SEC as f64;
        context.timer(self.round, startup as Ps);
    }

    fn send(&mut self, context: &mut Context, command: u8, value: u16) {
        for byte in frame(command, value) {
            self.bits.push_back(false);
            self.bits.extend((0..8).map(|bit| byte >> bit & 1 != 0));
            self.bits.push_back(true);
        }
        if !self.sending {
            self.next_bit(context);
        }
    }

    fn next_bit(&mut self, context: &mut Context) {
        self.sending = !self.bits.is_empty();
        if let Some(level) = self.bits.pop_front() {
            self.transmit.drive(context, Some(level));
            context.timer(SEND, BIT);
        }
    }

    fn fail(&mut self, context: &mut Context, error: u16, code: &'static str, what: String) -> Answer {
        self.send(context, 0x40, error);
        let message = format!("{}: {what}; {}", self.name, self.spec.source);
        context.note(Severity::Warning, code, message);
        Err(())
    }

    fn out_of_range(&mut self, context: &mut Context, what: String) -> Answer {
        self.fail(context, RANGE, "dfplayer-parameter", what)
    }

    fn play(&mut self, context: &mut Context, place: Place, number: u16) -> Answer {
        let Some(hertz) = self.file(place, number) else {
            let what = match self.card && self.now.source == CARD {
                true => format!("there is no file {number} in {}", place.words()),
                false => "there is no card".into(),
            };
            return self.fail(context, MISSING, "dfplayer-track", what);
        };
        (self.now.current, self.now.place) = (number, place);
        (self.now.hertz, self.now.position) = (Some(hertz), 0);
        self.enter(context, Playback::Playing);
        Ok(None)
    }

    /// To the other file of the two in the root.
    fn step(&mut self, context: &mut Context) -> Answer {
        let at = if self.now.place == Place::Root {
            self.now.current
        } else {
            1
        };
        self.play(context, Place::Root, if at == 1 { 2 } else { 1 })
    }

    fn choose(&mut self, context: &mut Context, source: u16) -> Answer {
        if !(1..=5).contains(&source) {
            return self.out_of_range(context, format!("source {source} is not 1 to 5"));
        }
        self.now.source = source as u8;
        (self.now.current, self.now.place) = (1, Place::Root);
        (self.now.hertz, self.now.position) = (None, 0);
        let asleep = source == 4;
        self.enter(context, if asleep { Playback::Sleeping } else { Playback::Stopped });
        if asleep {
            return Ok(None);
        }
        if self.now.source == CARD && self.card {
            self.choosing = context.t + CHOOSING;
            return Ok(None);
        }
        let what = format!("source {source} is not there; the card is 2");
        self.fail(context, MISSING, "dfplayer-device", what)
    }

    fn obey(&mut self, context: &mut Context, command: u8, value: u16) -> Answer {
        if command == 0x0c {
            self.start(context);
            return Ok(None);
        }
        if !self.ready || context.t < self.choosing {
            let what = "a command while it reads the card; wait until it says 3F, up to 1.5 s after power-on";
            return self.fail(context, BUSY, "dfplayer-busy", what.into());
        }
        if self.playback == Playback::Sleeping && !matches!(command, 0x0b | 0x09) {
            let what = "it sleeps; 0B or a reset wakes it";
            return self.fail(context, ASLEEP, "dfplayer-sleeping", what.into());
        }
        let [high, low] = value.to_be_bytes();
        let there = self.card && self.now.source == CARD;
        let now = &mut self.now;
        match command {
            0x01 | 0x02 => return self.step(context),
            0x03 => return self.play(context, Place::Root, value),
            0x04 => now.volume = (now.volume + 1).min(30),
            0x05 => now.volume = now.volume.saturating_sub(1),
            0x06 if value <= 30 => now.volume = low,
            0x06 => return self.out_of_range(context, format!("volume {value} is over 30")),
            0x07 if value <= 5 => now.equalizer = low,
            0x07 => return self.out_of_range(context, format!("equalizer {value} is over 5")),
            0x08 => {
                self.play(context, Place::Root, value)?;
                self.now.repeat = true;
            }
            0x09 => return self.choose(context, value),
            0x0a => {
                (now.hertz, now.position) = (None, 0);
                self.enter(context, Playback::Sleeping);
            }
            0x0b => self.enter(context, Playback::Stopped),
            0x0d if self.playback == Playback::Paused && now.hertz.is_some() => self.enter(context, Playback::Playing),
            0x0d => {
                let (place, current) = (now.place, now.current);
                return self.play(context, place, current);
            }
            0x0e => {
                if self.playback == Playback::Playing {
                    self.enter(context, Playback::Paused);
                }
            }
            0x0f if high > 0 && low > 0 => return self.play(context, Place::Folder(high), low.into()),
            0x0f => return self.out_of_range(context, "folders and files count from 1".into()),
            0x10 if high <= 1 && low <= 31 => (now.enabled, now.gain) = (high != 0, low),
            0x10 => return self.out_of_range(context, format!("gain {low} is over 31")),
            0x11 if value <= 1 => now.all = value == 1,
            0x12 => return self.play(context, Place::Mp3, value),
            0x16 => {
                now.position = 0;
                self.enter(context, Playback::Stopped);
            }
            0x17 if (1..=99).contains(&value) => {
                self.play(context, Place::Folder(low), 1)?;
                self.now.folder = true;
            }
            0x17 => return self.out_of_range(context, format!("folder {value} is not 1 to 99")),
            0x18 => {
                now.all = true;
                return self.step(context);
            }
            // For these two a zero switches on.
            0x19 if value <= 1 => now.repeat = value == 0,
            0x1a if value <= 1 => now.converter = value == 0,
            0x11 | 0x19 | 0x1a => return self.out_of_range(context, format!("{value} is neither 0 nor 1")),
            0x42 => {
                let state = match self.playback {
                    Playback::Playing => 1,
                    Playback::Paused => 2,
                    _ => 0,
                };
                return Ok(Some(u16::from(now.source) << 8 | state));
            }
            0x43 => return Ok(Some(now.volume.into())),
            0x44 => return Ok(Some(now.equalizer.into())),
            0x45 => {
                let mode = if now.repeat { 2 } else { u16::from(now.folder) };
                return Ok(Some(mode));
            }
            0x46 => return Ok(Some(1)),
            // How many files, which file, how many in a folder, how many folders.
            0x47 | 0x49 | 0x4b | 0x4d => return Ok(Some(0)),
            0x48 => return Ok(Some(if there { 2 } else { 0 })),
            0x4c => return Ok(Some(if there { now.current } else { 0 })),
            0x4e if (1..=99).contains(&value) => return Ok(Some(if there && value == 1 { 2 } else { 0 })),
            0x4e => return self.out_of_range(context, format!("folder {value} is not 1 to 99")),
            0x4f => return Ok(Some(there.into())),
            _ => {
                let what = format!("command {command:02X} is not modelled");
                return self.fail(context, FRAME, "dfplayer-command", what);
            }
        }
        Ok(None)
    }

    fn hear(&mut self, context: &mut Context) {
        for byte in std::mem::take(&mut self.receiver.bytes) {
            if self.got.is_empty() && byte != 0x7e {
                continue;
            }
            self.got.push(byte);
            let count = self.got.len();
            if matches!((count, byte), (2, 0..=0xfe) | (3, 0..=5 | 7..) | (10, 0..=0xee | 0xf0..)) {
                self.got.clear();
                if byte == 0x7e {
                    self.got.push(byte);
                }
                let what = "a message with a wrong version, length or end; it is 7E FF 06 ... EF";
                let _ = self.fail(context, FRAME, "dfplayer-frame", what.into());
                continue;
            }
            // Sections 3.2 and 3.4: the checksum may be left out. Its high byte is never EF,
            // for that the sum of six bytes is too small.
            let short = count == 8 && byte == 0xef;
            if count < 10 && !short {
                continue;
            }
            let mut message = [0; 10];
            message[..count].copy_from_slice(&std::mem::take(&mut self.got));
            let sum = u16::from_be_bytes([message[7], message[8]]);
            if !short && sum != checksum(&message) {
                let wanted = checksum(&message);
                let what = format!("checksum {sum:04X} instead of {wanted:04X}; it leaves the command out");
                let _ = self.fail(context, CHECKSUM, "dfplayer-checksum", what);
                continue;
            }
            let value = u16::from_be_bytes([message[5], message[6]]);
            if let Ok(answer) = self.obey(context, message[3], value) {
                if message[4] == 1 {
                    self.send(context, 0x41, 0);
                }
                if let Some(answer) = answer {
                    self.send(context, message[3], answer);
                }
            }
        }
        if std::mem::take(&mut self.receiver.errors) > 0 {
            let what = "a byte without a valid stop bit; it listens at 9600 baud only";
            let _ = self.fail(context, FRAME, "dfplayer-frame", what.into());
        }
    }

    /// The next sample of the file.
    fn advance(&mut self, context: &mut Context) {
        let Some(hertz) = self.now.hertz else { return };
        let phase = TAU * hertz * self.now.position as f64 / RATE as f64;
        self.sound(context, TONE * phase.sin());
        self.now.position += 1;
        if (self.now.position as f64) < self.spec.num("duration", 0.25) * RATE as f64 {
            return;
        }
        let (place, done) = (self.now.place, self.now.current);
        self.now.completed = Some(done);
        self.send(context, 0x3d, done);
        (self.now.hertz, self.now.position) = (None, 0);
        let other = if done == 1 { 2 } else { 1 };
        if self.now.repeat {
            let _ = self.play(context, place, done);
        } else if self.now.all || self.now.folder {
            let _ = self.play(context, place, other);
        } else {
            self.now.current = other;
            self.enter(context, Playback::Paused);
        }
    }

    fn look(&mut self, context: &mut Context) {
        let supply = self.supplied(context);
        let on = supply >= 0.9 * self.spec.num("min", 3.2);
        if on == (self.playback != Playback::Off) {
            return;
        }
        context.voltage(self.logic, if on { 3.3f64.min(supply) } else { 0.0 });
        for (index, output) in self.outputs.into_iter().enumerate() {
            let ohms = if index < 2 { SPEAKER_OHMS } else { 100.0 };
            context.resistance(output, if on { ohms } else { OFF_OHMS });
        }
        self.receiver = UartRx::at(9600);
        self.bits.clear();
        self.transmit.drive(context, on.then_some(true));
        if on {
            self.start(context);
        } else {
            self.ready = false;
            self.enter(context, Playback::Off);
        }
    }
}

impl Device for DfPlayer {
    fn build(&mut self, build: &mut Build) {
        let source = self.spec.source.clone();
        self.name = build.part().id.clone();
        self.supply = build.pin("VCC|VDD");
        self.ground = build.pin("GND");
        self.receive = build.pin("RX");
        let (supply, ground) = (self.supply, self.ground);
        let (min, max) = (self.spec.num("min", 3.2), self.spec.num("max", 5.0));
        build.power(supply, ground, min, max, source.clone());
        let resistor = |build: &mut Build, a, b| build.add(ElementDef::Resistor { a, b, ohms: OFF_OHMS });
        let rail = build.fresh();
        self.logic = build.add(ElementDef::Regulated {
            output: rail,
            reference: ground,
            supply,
            volts: 0.0,
        });
        self.load = build.add(ElementDef::Current {
            from: supply,
            to: ground,
            amps: 0.0,
        });
        // What the module says is no news to it.
        let listening = build.inputs.len();
        let transmit = build.pin("TX");
        self.transmit = PushPull::new(build, transmit, rail);
        if let Some(busy) = build.try_pin("BUSY") {
            self.busy = PushPull::new(build, busy, rail);
        } else {
            let nowhere = build.fresh();
            self.busy = PushPull::new(build, nowhere, rail);
        }
        for (index, name) in ["SPK1|SPK_1", "SPK2|SPK_2", "DAC_R", "DAC_L"].into_iter().enumerate() {
            let pin = build.try_pin(name).unwrap_or_else(|| build.fresh());
            let inside = build.fresh();
            self.sources[index] = build.add(ElementDef::Voltage {
                plus: inside,
                minus: ground,
                volts: 0.0,
            });
            self.outputs[index] = resistor(build, inside, pin);
        }
        for output in &self.outputs[..2] {
            build.limit(
                *output,
                "speaker output",
                Limit {
                    // 3 W into 4 ohm, as a peak.
                    amps: 1.23,
                    source: source.clone(),
                    ..Limit::default()
                },
            );
        }
        build.inputs.truncate(listening);
        build.timer(LOOK, 0);
    }

    fn input(&mut self, context: &mut Context, node: NodeId, volts: f64) {
        if node == self.supply {
            self.look(context);
        }
        if node != self.receive || self.playback == Playback::Off {
            return;
        }
        let high = volts - context.volts(self.ground) >= 1.65;
        if std::mem::replace(&mut self.high, high) != high {
            let waited = self.receiver.due().is_some();
            self.receiver.edge(context.t, high);
            if let Some(due) = self.receiver.due().filter(|_| !waited) {
                context.timer(RECEIVE, due - context.t);
            }
        }
    }

    fn timer(&mut self, context: &mut Context, id: u32) {
        match id {
            RECEIVE => {
                if self.receiver.due().is_some_and(|due| due <= context.t) {
                    self.receiver.poll(context.t);
                    self.hear(context);
                    if let Some(due) = self.receiver.due() {
                        context.timer(RECEIVE, due - context.t);
                    }
                }
            }
            SEND => self.next_bit(context),
            PLAY => {
                self.playing = self.playback == Playback::Playing;
                if self.playing {
                    context.timer(PLAY, SEC / RATE as Ps);
                    self.advance(context);
                }
            }
            LOOK => self.look(context),
            _ if id == self.round && self.playback == Playback::Boot => {
                self.ready = true;
                self.enter(context, Playback::Stopped);
                self.send(context, 0x3f, if self.card { 2 } else { 0 });
            }
            _ => {}
        }
    }

    fn command(&mut self, context: &mut Context, name: &str, _value: &Value) -> Result<(), String> {
        let there = match name {
            "insert" => true,
            "remove" => false,
            _ => return Err(format!("understands insert and remove, for the card, not {name:?}")),
        };
        self.card = there;
        if self.playback == Playback::Off {
            return Ok(());
        }
        if !there && self.now.source == CARD {
            (self.now.hertz, self.now.position) = (None, 0);
            if self.ready {
                self.enter(context, Playback::Stopped);
            }
        }
        self.send(context, if there { 0x3a } else { 0x3b }, CARD.into());
        if there && self.now.source == CARD && self.ready {
            let _ = self.play(context, Place::Root, 1);
        }
        Ok(())
    }

    fn state(&self, _seen: &Seen) -> Value {
        json!({
            "kind": "dfplayer",
            "ready": self.ready,
            "card": self.card,
            "volume": self.now.volume,
            "equalizer": self.now.equalizer,
            "state": match self.playback {
                Playback::Off => "off",
                Playback::Boot => "starting",
                Playback::Stopped => "stopped",
                Playback::Playing => "playing",
                Playback::Paused => "paused",
                Playback::Sleeping => "asleep",
            },
            "file": self.now.current,
            "place": self.now.place.words(),
            "hz": self.now.hertz.unwrap_or(0.0),
            "position": self.now.position as f64 / RATE as f64,
            "completed": self.now.completed,
            "amps": self.amps,
        })
    }
}
