//! What the Wi-Fi driver does on air: scanning, joining, sending, receiving, saving power.
//!
//! MAC and PHY of these chips are undocumented, and Espressif's driver above them (libnet80211,
//! libpp, libphy) is a binary. The model therefore takes the place of that driver: `driver.rs`
//! answers the program's calls, and this file keeps its state and its times. Frames take the air
//! time and the supply current of their length and rate.

use crate::driver::{self, Call, Program, Then};
use crate::network::{AccessPoint, Router, ROUTER_MAC};
use crate::power::{RadioState, Rate};
use crate::regs::*;
use crate::sys::{Source, Sys};
use silicon::time::{Ps, MS, US};
use std::collections::VecDeque;

/// What a frame carries.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// Scanning, joining, leaving, or a beacon. Of these only length and time are simulated.
    Management,
    Acknowledgement,
    /// A whole Ethernet frame, as the program's network stack sees it.
    Data(Vec<u8>),
    EspNow {
        to: [u8; 6],
        data: Vec<u8>,
    },
}

/// One frame on air.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub channel: u8,
    pub rate: Rate,
    pub dbm: f64,
    /// Length on air, with headers, encryption and checksum.
    pub bytes: u32,
    pub content: Content,
}

impl Frame {
    /// Centre of the channel in MHz.
    pub fn frequency(&self) -> f64 {
        match self.channel {
            14 => 2484.0,
            channel => 2407.0 + 5.0 * channel.max(1) as f64,
        }
    }

    pub fn air_time(&self) -> Ps {
        self.rate.air_time(self.bytes)
    }
}

/// 100 time units of 1024 us, the usual distance of beacons.
const BEACON: Ps = 102_400 * US;
/// Length of a beacon with the usual entries.
const BEACON_BYTES: u32 = 250;
/// How long the receiver is on for a beacon: the frame, and a margin for the sleep clock's drift.
const BEACON_WINDOW: Ps = 3 * MS;
/// IEEE 802.11, short interframe space at 2.4 GHz.
const SHORT_SPACE: Ps = 10 * US;
/// The wait before sending: the interframe space DIFS and the mean of the first backoff window, 0
/// to 15 slots of 9 us.
const TURN: Ps = 28 * US + 7 * 9 * US;
const ACKNOWLEDGEMENT_BYTES: u32 = 14;
/// Time a scan spends on every channel (ESP-IDF programming guide, `scan_time`).
const DWELL: Ps = 120 * MS;
/// The network behind the access point takes a millisecond to answer.
const NETWORK_DELAY: Ps = MS;
/// Probe request: header, name, rates and capabilities.
const PROBE_BYTES: u32 = 110;
/// Authentication, association, second and fourth message of the key exchange.
const JOIN_BYTES: [u32; 4] = [30, 130, 163, 141];
const LEAVE_BYTES: u32 = 30;

/// `wifi_event_t` of ESP-IDF 5.2.
const SCAN_DONE: u32 = 1;
pub const STATION_START: u32 = 2;
pub const STATION_STOP: u32 = 3;
const STATION_CONNECTED: u32 = 4;
const STATION_DISCONNECTED: u32 = 5;
pub const AP_START: u32 = 12;
pub const AP_STOP: u32 = 13;

/// `wifi_err_reason_t`.
const REASON_LEAVES: u8 = 8;
const REASON_NO_ACCESS_POINT: u8 = 201;
const REASON_HANDSHAKE_TIMEOUT: u8 = 204;

/// `wifi_auth_mode_t` and `wifi_cipher_type_t`.
const WPA2_PSK: u8 = 3;
const CCMP: u8 = 4;

/// Offsets in `wifi_sta_config_t` and `wifi_ap_config_t`.
const NAME: usize = 0;
const NAME_LENGTH: usize = 32;
const PASSWORD: usize = 32;
const PASSWORD_LENGTH: usize = 64;
const STATION_SCAN_METHOD: usize = 96;
const STATION_CHANNEL: usize = 107;
const AP_CHANNEL: usize = 97;

const BROADCAST: [u8; 6] = [0xff; 6];

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Link {
    #[default]
    Idle,
    Scanning,
    Joining,
    Up,
}

/// What happens at a time known in advance.
enum Coming {
    /// Tune to this entry of the scan's list of channels.
    Channel(usize),
    Join(JoinStep),
    Send(Rate, u32, Content),
    Sent(Content),
    Receive(Content),
    Acknowledge,
    /// The receiver may go off if nothing is going on.
    Quiet,
    /// A beacon of the access point this station has joined.
    Beacon,
    /// A beacon that the chip sends as an access point.
    OwnBeacon,
    /// ESP-NOW: tell the program how sending went.
    Told([u8; 6], bool),
}

enum JoinStep {
    /// Send this message; behind the last one the station has joined.
    Message(usize),
    HandshakeTimeout,
}

pub struct Radio {
    /// The driver's functions were found in the program.
    pub on: bool,
    pub program: Program,
    pub access_point: AccessPoint,
    pub router: Router,
    pub initialized: bool,
    pub started: bool,
    /// The PHY has power.
    pub powered: bool,
    pub state: RadioState,
    /// `wifi_mode_t`: bit 0 station, bit 1 access point.
    pub mode: u32,
    /// `wifi_config_t` and address of the station and of the access point.
    pub settings: [Vec<u8>; 2],
    pub addresses: [[u8; 6]; 2],
    /// The program's functions for received frames.
    pub receivers: [u32; 2],
    /// Highest output power in dBm.
    pub limit: f64,
    /// `wifi_ps_type_t`; 0 keeps the receiver on.
    pub saving: u32,
    pub sleeps_disconnected: bool,
    pub min_active: Ps,
    /// The receiver stays on until then.
    pub active: Ps,
    pub link: Link,
    /// The channels of the running scan, whether it is to join a network, and what it found.
    plan: Vec<u8>,
    joins: bool,
    pub found: bool,
    /// The program waits in `esp_wifi_scan_start` for the end of the scan.
    pub scan_blocks: bool,
    pub channel: u8,
    pub esp_now: bool,
    pub esp_now_sent: u32,
    pub peers: Vec<[u8; 6]>,
    pub semaphore: u32,
    pub has_interrupt: bool,
    /// The medium is taken until then.
    clear: Ps,
    coming: Vec<(Ps, u64, Coming)>,
    count: u64,
    /// Calls into the program that wait for the driver's task, and received frames.
    work: VecDeque<Call>,
    inbox: VecDeque<Vec<u8>>,
    pub scripts: Vec<driver::Script>,
    /// Memory that the driver took from the program.
    pub buffers: Vec<u32>,
    /// Everything the chip has sent, with the time at which each frame began.
    pub sent: Vec<(Ps, Frame)>,
}

impl Radio {
    pub fn new() -> Radio {
        Radio {
            on: false,
            program: Program::default(),
            access_point: AccessPoint::default(),
            router: Router::default(),
            initialized: false,
            started: false,
            powered: false,
            state: RadioState::Off,
            mode: 0,
            settings: [Vec::new(), Vec::new()],
            addresses: [[0; 6]; 2],
            receivers: [0; 2],
            limit: 20.0,
            saving: 1,
            sleeps_disconnected: true,
            min_active: 50 * MS,
            active: 0,
            link: Link::Idle,
            plan: Vec::new(),
            joins: false,
            found: false,
            scan_blocks: false,
            channel: 0,
            esp_now: false,
            esp_now_sent: 0,
            peers: Vec::new(),
            semaphore: 0,
            has_interrupt: false,
            clear: 0,
            coming: Vec::new(),
            count: 0,
            work: VecDeque::new(),
            inbox: VecDeque::new(),
            scripts: Vec::new(),
            buffers: Vec::new(),
            sent: Vec::new(),
        }
    }

    /// The program, the surroundings and what was sent before outlive a reset.
    pub fn reset(&mut self, s: &mut Sys) {
        let old = std::mem::replace(self, Radio::new());
        (self.on, self.program) = (old.on, old.program);
        (self.access_point, self.sent) = (old.access_point, old.sent);
        s.cancel(Source::Radio);
        s.set_irq(ETS_WIFI_MAC_INTR_SOURCE, false);
    }

    pub fn state(&self) -> RadioState {
        if self.powered {
            self.state
        } else {
            RadioState::Off
        }
    }

    // The medium

    fn plan(&mut self, s: &mut Sys, t: Ps, what: Coming) {
        self.count += 1;
        self.coming.push((t.max(s.now), self.count, what));
        self.arm(s);
    }

    fn arm(&self, s: &mut Sys) {
        match self.coming.iter().map(|entry| entry.0).min() {
            Some(t) => s.at(Source::Radio, t),
            None => s.cancel(Source::Radio),
        }
    }

    /// Lets the receiver go off at the end of the active time.
    pub fn plan_quiet(&mut self, s: &mut Sys, t: Ps) {
        self.plan(s, t, Coming::Quiet);
    }

    /// Queues a frame and returns the time at which it has been acknowledged.
    pub fn send(&mut self, s: &mut Sys, rate: Rate, bytes: u32, content: Content) -> Ps {
        let start = self.clear.max(s.now) + TURN;
        self.plan(s, start, Coming::Send(rate, bytes, content));
        self.clear = start + rate.air_time(bytes) + SHORT_SPACE + Rate::G24.air_time(ACKNOWLEDGEMENT_BYTES);
        self.active = self.active.max(self.clear + self.min_active);
        self.clear
    }

    /// Sends an Ethernet frame of the program to the access point.
    pub fn send_data(&mut self, s: &mut Sys, data: Vec<u8>) {
        self.send(s, Rate::N7, on_air(data.len()), Content::Data(data));
    }

    /// To one ESP-NOW peer. Nobody is there to acknowledge: seven more attempts, except for a
    /// broadcast, which needs no answer.
    pub fn send_esp_now(&mut self, s: &mut Sys, to: [u8; 6], data: &[u8]) {
        let all = to == BROADCAST;
        let mut end = 0;
        for _ in 0..if all { 1 } else { 8 } {
            let content = Content::EspNow {
                to,
                data: data.to_vec(),
            };
            end = self.send(s, Rate::B1, 43 + data.len() as u32, content);
        }
        self.plan(s, end, Coming::Told(to, all));
        self.plan(s, end, Coming::Quiet);
    }

    /// A frame has arrived completely.
    pub fn receive(&mut self, s: &mut Sys, frame: Frame) {
        if self.link == Link::Up && frame.channel == self.channel {
            self.plan(s, s.now, Coming::Receive(frame.content));
        }
    }

    fn begin(&mut self, s: &mut Sys, rate: Rate, bytes: u32, content: Content) {
        let (dbm, milliamps) = rate.power(s.model, self.limit);
        self.state = RadioState::Sending(milliamps);
        let frame = Frame {
            channel: self.channel.max(1),
            rate,
            dbm,
            bytes,
            content: content.clone(),
        };
        self.plan(s, s.now + frame.air_time(), Coming::Sent(content));
        self.sent.push((s.now, frame));
    }

    pub fn fire(&mut self, s: &mut Sys) {
        let now = s.now;
        let next = |radio: &Radio| {
            let due = radio.coming.iter().enumerate().filter(|(_, entry)| entry.0 <= now);
            due.min_by_key(|(_, entry)| (entry.0, entry.1)).map(|(index, _)| index)
        };
        while let Some(index) = next(self) {
            let (_, _, what) = self.coming.swap_remove(index);
            self.happen(s, what);
        }
        self.arm(s);
    }

    fn happen(&mut self, s: &mut Sys, what: Coming) {
        match what {
            Coming::Channel(index) => self.visit(s, index),
            Coming::Join(step) => self.join_step(s, step),
            Coming::Send(rate, bytes, content) => self.begin(s, rate, bytes, content),
            Coming::Sent(content) => {
                self.state = RadioState::Listening;
                let Content::Data(data) = content else { return };
                if !self.access_point.present {
                    return;
                }
                for answer in self.router.handle(&data) {
                    let start = self.clear.max(s.now + NETWORK_DELAY) + TURN;
                    let end = start + Rate::N7.air_time(on_air(answer.len()));
                    self.clear = end + SHORT_SPACE + Rate::G24.air_time(ACKNOWLEDGEMENT_BYTES);
                    self.plan(s, end, Coming::Receive(Content::Data(answer)));
                }
            }
            Coming::Receive(content) => {
                let (Link::Up, Content::Data(data)) = (self.link, content) else {
                    return;
                };
                self.inbox.push_back(data);
                self.active = self.active.max(s.now + self.min_active);
                self.plan(s, s.now + SHORT_SPACE, Coming::Acknowledge);
                s.set_irq(ETS_WIFI_MAC_INTR_SOURCE, true);
            }
            Coming::Acknowledge => self.begin(s, Rate::G24, ACKNOWLEDGEMENT_BYTES, Content::Acknowledgement),
            Coming::Quiet => {
                // Modem sleep: the receiver is off between beacons.
                if self.dozes() && s.now < self.active {
                    self.plan(s, self.active, Coming::Quiet);
                } else if self.dozes() {
                    self.state = RadioState::Off;
                }
            }
            Coming::Beacon => {
                if self.link == Link::Up {
                    if self.state == RadioState::Off {
                        self.state = RadioState::Listening;
                    }
                    self.plan(s, s.now + BEACON, Coming::Beacon);
                    self.plan(s, s.now + BEACON_WINDOW, Coming::Quiet);
                }
            }
            Coming::OwnBeacon => {
                if self.started && self.mode & 2 != 0 {
                    self.send(s, Rate::B1, BEACON_BYTES, Content::Management);
                    self.plan(s, s.now + BEACON, Coming::OwnBeacon);
                }
            }
            Coming::Told(address, arrived) => {
                if self.esp_now_sent != 0 {
                    let told = Call::new(self.esp_now_sent, &[0, !arrived as u32]).with(0, address.to_vec());
                    self.work(s, told);
                }
            }
        }
    }

    fn dozes(&self) -> bool {
        self.mode == 1
            && match self.link {
                Link::Up => self.saving != 0,
                Link::Idle => self.sleeps_disconnected,
                _ => false,
            }
    }

    // Start and stop

    pub fn start(&mut self, s: &mut Sys) {
        self.started = true;
        self.work(s, Call::new(self.program.phy_enable, &[1]));
        if self.mode & 1 != 0 {
            self.post(s, STATION_START, Vec::new());
        }
        if self.mode & 2 != 0 {
            self.post(s, AP_START, Vec::new());
            self.channel = self.settings[1].get(AP_CHANNEL).copied().unwrap_or(1).max(1);
            self.plan(s, s.now + 300 * MS, Coming::OwnBeacon);
        }
        self.plan(s, s.now + 200 * MS, Coming::Quiet);
    }

    pub fn stop(&mut self, s: &mut Sys) {
        self.started = false;
        self.leave(s);
        self.forget();
        if self.mode & 1 != 0 {
            self.post(s, STATION_STOP, Vec::new());
        }
        if self.mode & 2 != 0 {
            self.post(s, AP_STOP, Vec::new());
        }
        self.work(s, Call::new(self.program.phy_disable, &[1]));
    }

    /// Drops everything planned and received.
    pub fn forget(&mut self) {
        self.coming.clear();
        self.inbox.clear();
    }

    // Scanning and joining

    /// The channel that the program's settings name, or 0.
    pub fn wanted_channel(&self) -> u8 {
        self.settings[0].get(STATION_CHANNEL).copied().unwrap_or(0)
    }

    /// Visits one channel, or all of them for 0.
    pub fn scan(&mut self, s: &mut Sys, only: u8, joins: bool) {
        self.plan = if only != 0 { vec![only] } else { (1..=13).collect() };
        (self.joins, self.found, self.link) = (joins, false, Link::Scanning);
        self.plan(s, s.now, Coming::Channel(0));
    }

    fn visit(&mut self, s: &mut Sys, index: usize) {
        let Some(&channel) = self.plan.get(index) else {
            self.link = Link::Idle;
            self.plan(s, s.now, Coming::Quiet);
            if self.joins {
                self.lost(s, REASON_NO_ACCESS_POINT);
            } else if !self.scan_blocks {
                self.scanned(s);
            }
            return;
        };
        self.channel = channel;
        self.state = RadioState::Listening;
        self.send(s, Rate::B1, PROBE_BYTES, Content::Management);
        let there = self.access_point.present && channel == self.access_point.channel;
        let name = self.access_point.ssid.as_ref();
        let wanted = !self.joins || name.is_none_or(|name| name.as_bytes() == self.ssid());
        if there && wanted {
            self.found = true;
            let visits_all = self.settings[0].get(STATION_SCAN_METHOD) == Some(&1);
            if self.joins && !visits_all {
                self.link = Link::Joining;
                // The answer takes 300 bytes at 1 Mbit/s.
                return self.plan(s, self.clear + 4 * MS, Coming::Join(JoinStep::Message(0)));
            }
        }
        if self.joins && self.found && index + 1 == self.plan.len() {
            self.channel = self.access_point.channel;
            self.link = Link::Joining;
            return self.plan(s, s.now + DWELL, Coming::Join(JoinStep::Message(0)));
        }
        self.plan(s, s.now + DWELL, Coming::Channel(index + 1));
    }

    fn join_step(&mut self, s: &mut Sys, step: JoinStep) {
        if self.link != Link::Joining {
            return;
        }
        let JoinStep::Message(index) = step else {
            return self.lost(s, REASON_HANDSHAKE_TIMEOUT);
        };
        let open = self.password().is_empty();
        let right = self.access_point.password.as_ref();
        if index == 3 && !open && right.is_some_and(|right| right.as_bytes() != self.password()) {
            // The access point stays silent after a message that it cannot check.
            return self.plan(s, s.now + 3000 * MS, Coming::Join(JoinStep::HandshakeTimeout));
        }
        // An open network needs no key exchange.
        let messages = if open { 2 } else { JOIN_BYTES.len() };
        if index < messages {
            let end = self.send(s, Rate::B1, JOIN_BYTES[index], Content::Management);
            // The access point answers within two milliseconds.
            return self.plan(s, end + 2 * MS, Coming::Join(JoinStep::Message(index + 1)));
        }
        self.link = Link::Up;
        // `wifi_event_sta_connected_t`.
        let mut event = vec![0; 48];
        self.put_name(&mut event);
        event[33..39].copy_from_slice(&ROUTER_MAC);
        event[39] = self.channel;
        event[40] = if open { 0 } else { WPA2_PSK };
        event[44] = 1;
        self.post(s, STATION_CONNECTED, event);
        self.plan(s, s.now + BEACON, Coming::Beacon);
        self.plan(s, self.active, Coming::Quiet);
    }

    pub fn leave(&mut self, s: &mut Sys) {
        let before = std::mem::replace(&mut self.link, Link::Idle);
        if before == Link::Up {
            self.send(s, Rate::B1, LEAVE_BYTES, Content::Management);
        }
        if before != Link::Idle && (self.joins || before == Link::Up) {
            self.lost(s, REASON_LEAVES);
        }
        self.coming
            .retain(|entry| !matches!(entry.2, Coming::Channel(_) | Coming::Join(_)));
        self.plan(s, s.now + self.min_active, Coming::Quiet);
    }

    pub fn ssid(&self) -> &[u8] {
        text(&self.settings[0], NAME, NAME_LENGTH)
    }

    fn password(&self) -> &[u8] {
        text(&self.settings[0], PASSWORD, PASSWORD_LENGTH)
    }

    /// Name and its length, as the events about a network begin.
    fn put_name(&self, event: &mut [u8]) {
        let name = self.ssid();
        event[..name.len()].copy_from_slice(name);
        event[NAME_LENGTH] = name.len() as u8;
    }

    fn lost(&mut self, s: &mut Sys, reason: u8) {
        self.link = Link::Idle;
        // `wifi_event_sta_disconnected_t`.
        let mut event = vec![0; 41];
        self.put_name(&mut event);
        event[39] = reason;
        event[40] = -128i8 as u8;
        if reason != REASON_NO_ACCESS_POINT {
            event[33..39].copy_from_slice(&ROUTER_MAC);
            event[40] = self.access_point.rssi as u8;
        }
        self.post(s, STATION_DISCONNECTED, event);
    }

    /// `wifi_event_sta_scan_done_t`.
    pub fn scanned(&mut self, s: &mut Sys) {
        self.post(s, SCAN_DONE, vec![0, 0, 0, 0, self.found as u8, 0, 0, 0]);
    }

    /// The access point as the beginning of a `wifi_ap_record_t`.
    pub fn record(&self) -> Vec<u8> {
        let name = match &self.access_point.ssid {
            Some(name) => name.as_bytes(),
            None if self.ssid().is_empty() => b"simulated",
            None => self.ssid(),
        };
        let length = name.len().min(NAME_LENGTH);
        let mut record = vec![0; 68];
        record[..6].copy_from_slice(&ROUTER_MAC);
        record[6..6 + length].copy_from_slice(&name[..length]);
        record[39] = self.access_point.channel;
        record[44] = self.access_point.rssi as u8;
        record[48] = WPA2_PSK;
        (record[52], record[56]) = (CCMP, CCMP);
        // 802.11b, g and n.
        record[64] = 7;
        record
    }

    // The driver's task

    /// Gives the driver's task something to do and wakes it by its interrupt.
    pub fn work(&mut self, s: &mut Sys, call: Call) {
        self.work.push_back(call);
        s.set_irq(ETS_WIFI_MAC_INTR_SOURCE, true);
    }

    /// Hands an event to the program's event loop.
    fn post(&mut self, s: &mut Sys, id: u32, data: Vec<u8>) {
        let program = &self.program;
        let mut call = Call::new(
            program.event_post,
            &[program.event_base, id, 0, data.len() as u32, u32::MAX],
        );
        if !data.is_empty() {
            call = call.with(2, data);
        }
        self.work(s, call);
    }

    /// What the driver's task does next; without work it waits for its semaphore.
    pub fn next_call(&mut self) -> Call {
        if let Some(call) = self.work.pop_front() {
            return call;
        }
        if let Some(frame) = self.inbox.pop_front() {
            let size = frame.len() as u32;
            return Call::new(self.program.malloc, &[size]).then(Then::Frame(frame));
        }
        Call::new(self.program.semaphore_take, &[self.semaphore, u32::MAX])
    }
}

fn text(settings: &[u8], at: usize, longest: usize) -> &[u8] {
    let bytes = settings.get(at..at + longest).unwrap_or(&[]);
    &bytes[..bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len())]
}

/// Bytes on air of an Ethernet frame: in place of its header of 14 bytes come the one of 802.11
/// (24, and 2 for quality of service), LLC (8), encryption (16) and checksum (4).
fn on_air(length: usize) -> u32 {
    (length as u32).saturating_sub(14) + 24 + 2 + 8 + 16 + 4
}
