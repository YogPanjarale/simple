//! The program's side of the Wi-Fi driver: its functions, its task and its interrupt.
//!
//! When the program's ELF names them, calls to the functions listed in `driver.txt` and to the
//! calibration of the PHY end up here instead of in Espressif's binaries. Everything else stays
//! the program's own code: `esp_wifi_init`, the PHY glue with its calibration data in flash,
//! events, lwIP and DHCP.
//!
//! Like the real driver the model lives inside the program, as a FreeRTOS task with the same name,
//! stack and priority and as an interrupt handler, and calls functions of FreeRTOS and ESP-IDF at
//! their addresses in the ELF.
//!
//! For another chip: the calling convention is in `argument`, `finish`, `make_call` and
//! `driver_entry`, the interrupt source in the registers, the rows of the data sheet in `power.rs`.

use crate::network::AccessPoint;
use crate::power::RadioState;
use crate::radio::{Frame, Link};
use crate::regs::*;
use crate::soc::FLASH_AT;
use crate::Esp;
use silicon::chip::Severity;
use silicon::core::Processor;
use silicon::elf::Image;
use silicon::time::{Ps, US};
use std::collections::{HashMap, VecDeque};

/// Exported by libnet80211 and libespnow of ESP-IDF 5.2 for either chip.
const EXPORTS: &str = include_str!("driver.txt");
/// Hardware access of libphy, called from ESP-IDF's open `phy_init.c`.
const PHY: [&str; 9] = [
    "register_chipv7_phy",
    "phy_wakeup_init",
    "phy_close_rf",
    "phy_xpd_tsens",
    "phy_init_param_set",
    "phy_wifi_enable_set",
    "phy_param_track_tot",
    "phy_dig_reg_backup",
    "phy_track_pll",
];

/// Settings without a visible effect here that nearly every program makes.
const SILENT: [&str; 14] = [
    "set_storage",
    "set_keep_alive_time",
    "set_sleep_wait_broadcast_data_time",
    "internal_set_log_level",
    "internal_set_log_mod",
    "internal_set_sta_ip",
    "internal_reg_netstack_buf_cb",
    "internal_update_light_sleep_default_params",
    "skip_supp_pmkcaching",
    "sta_get_rsnxe",
    "sta_get_mgmt_group_cipher",
    "sta_pmf_enabled",
    "esp_now_register_recv_cb",
    "esp_now_set_pmk",
];

/// The function whose bytes give the model addresses of its own inside the program. It is
/// replaced, so nothing else runs there.
const HOME: &str = "esp_wifi_init_internal";
const TASK: u32 = 4;
const INTERRUPT: u32 = 8;
const RETURN: u32 = 12;

/// `esp_err.h`, `esp_wifi.h` and `esp_now.h`.
const OK: u32 = 0;
const INVALID_ARGUMENT: u32 = 0x102;
const NOT_INITIALIZED: u32 = 0x3001;
const NOT_STARTED: u32 = 0x3002;
const BAD_MODE: u32 = 0x3005;
const BUSY: u32 = 0x3006;
const CONNECTED: u32 = 0x3007;
const NO_SSID: u32 = 0x300a;
const NOT_CONNECTED: u32 = 0x300f;
const ESP_NOW_NOT_INITIALIZED: u32 = 0x3065;
const ESP_NOW_NOT_FOUND: u32 = 0x3069;

/// `sizeof(wifi_config_t)` in ESP-IDF 5.2.
const SETTINGS_SIZE: u32 = 180;
/// Offsets in `wifi_init_config_t`: `static_rx_buf_num`, `wifi_task_core_id` and
/// `sta_disconnected_pm`.
const RECEIVE_BUFFERS: u32 = 120;
const TASK_CORE: u32 = 180;
const DISCONNECTED_SAVING: u32 = 200;
/// Size of a receive buffer of the real driver.
const RECEIVE_BUFFER: u32 = 1700;
/// Offset of `channel` in `wifi_scan_config_t`.
const SCAN_CHANNEL: u32 = 8;
/// Stack and priority as the driver prints them.
const TASK_STACK: u32 = 3584;
const TASK_PRIORITY: u32 = 23;
/// `ESP_INTR_FLAG_LEVEL1`.
const LEVEL_1: u32 = 2;
/// `queueQUEUE_TYPE_BINARY_SEMAPHORE` of FreeRTOS.
const BINARY_SEMAPHORE: u32 = 3;
/// "Full calibration takes 100 ms longer than the partial calibration" (ESP-IDF programming
/// guide, RF calibration); `PHY_RF_CAL_FULL`.
const FULL_CALIBRATION: u32 = 2;
const CALIBRATION_US: u32 = 100_000;
/// Stack that the task keeps for the data of its calls.
const TASK_ROOM: u32 = 256;

/// Functions and variables of the program that the model uses.
#[derive(Default, Clone, Copy)]
pub struct Program {
    home: u32,
    event_variable: u32,
    /// What the variable holds: the name under which Wi-Fi events are posted.
    pub event_base: u32,
    pub event_post: u32,
    semaphore_give: u32,
    pub semaphore_take: u32,
    queue_create: u32,
    task_create: u32,
    task_delete: u32,
    task_delay: u32,
    interrupt_allocate: u32,
    yield_from_interrupt: u32,
    pub malloc: u32,
    free: u32,
    pub phy_enable: u32,
    pub phy_disable: u32,
}

impl Program {
    /// `None` for a program without Wi-Fi.
    fn find(image: &Image) -> Option<Program> {
        let at = |name| image.symbol(name).map(|symbol| symbol.address);
        Some(Program {
            home: at(HOME)?,
            event_variable: at("WIFI_EVENT")?,
            event_base: 0,
            event_post: at("esp_event_post")?,
            semaphore_give: at("xQueueGiveFromISR")?,
            semaphore_take: at("xQueueSemaphoreTake")?,
            queue_create: at("xQueueGenericCreate")?,
            task_create: at("xTaskCreatePinnedToCore")?,
            task_delete: at("vTaskDelete")?,
            task_delay: at("vTaskDelay")?,
            interrupt_allocate: at("esp_intr_alloc")?,
            yield_from_interrupt: at("vPortYieldFromISR")?,
            malloc: at("malloc")?,
            free: at("free")?,
            phy_enable: at("esp_phy_enable")?,
            phy_disable: at("esp_phy_disable")?,
        })
    }
}

/// What stands at an address where the model takes over from the program.
#[derive(Clone, Copy, Debug)]
pub enum Hook {
    /// A function of the driver.
    Function(&'static str),
    /// An address of the model's own, as offset from `HOME`.
    Entry(u32),
}

/// What to do with the result of a call into the program.
pub enum Then {
    Nothing,
    Semaphore,
    Buffer,
    /// Memory for this received frame.
    Frame(Vec<u8>),
    /// The word on the stack says whether another task is to run.
    Yield,
    ScanEnd,
}

/// A call into the program.
pub struct Call {
    function: u32,
    arguments: Vec<u32>,
    /// Bytes put on the stack for the call, and the argument that points to them.
    data: Option<(usize, Vec<u8>)>,
    then: Then,
}

impl Call {
    pub fn new(function: u32, arguments: &[u32]) -> Call {
        Call {
            function,
            arguments: arguments.to_vec(),
            data: None,
            then: Then::Nothing,
        }
    }

    pub fn with(self, argument: usize, data: Vec<u8>) -> Call {
        Call {
            data: Some((argument, data)),
            ..self
        }
    }

    pub fn then(self, then: Then) -> Call {
        Call { then, ..self }
    }
}

/// A replaced function, or the model's task, that is calling the program.
pub struct Script {
    /// Stack pointer and return address at its start.
    stack: u32,
    back: u32,
    /// Stack taken for the data of the calls.
    room: u32,
    calls: VecDeque<Call>,
    then: Then,
    /// The driver's task: never returns, but waits for its semaphore instead.
    task: bool,
    result: u32,
}

impl Script {
    /// The stack pointer during its calls, by which it is found again.
    fn low(&self) -> u32 {
        self.stack.wrapping_sub(self.room)
    }
}

impl Esp {
    /// Looks up the driver in a program.
    pub(crate) fn find_driver(&mut self, image: &Image) {
        self.hooks = HashMap::new();
        let program = Program::find(image);
        self.soc.radio.on = program.is_some();
        self.soc.radio.program = program.unwrap_or_default();
        let Some(program) = program else { return };
        for name in EXPORTS.lines().chain(PHY) {
            if let Some(symbol) = image.symbol(name) {
                self.hooks.insert(symbol.address, Hook::Function(name));
            }
        }
        for entry in [TASK, INTERRUPT, RETURN] {
            self.hooks.insert(program.home + entry, Hook::Entry(entry));
        }
    }

    /// Takes over as long as the program stands at an address of the driver.
    pub(crate) fn run_driver(&mut self) {
        while let Some(hook) = self.hooks.get(&self.cpu.pc).copied() {
            self.soc.s.now = self.soc.clock.time(self.cpu.cycles);
            // The current may change, and events may be due earlier.
            self.soc.s.end = true;
            match hook {
                Hook::Function(name) => {
                    self.soc.s.pc = self.cpu.x[1];
                    self.driver_call(name);
                }
                Hook::Entry(entry) => {
                    if !self.driver_entry(entry) {
                        return;
                    }
                }
            }
        }
    }

    /// The access point that the program can reach.
    pub fn access_point(&mut self) -> &mut AccessPoint {
        &mut self.soc.radio.access_point
    }

    /// First lines of the web requests that the simulated network has answered.
    pub fn web_requests(&self) -> &[String] {
        &self.soc.radio.router.requests
    }

    /// The frames that the chip has sent since the last call, each with the time at which it
    /// began. Its end is `Frame::air_time` later.
    pub fn radio_sent(&mut self) -> Vec<(Ps, Frame)> {
        std::mem::take(&mut self.soc.radio.sent)
    }

    /// Gives the chip a frame that has arrived completely at a time. It takes frames with data on
    /// its channel while it is connected, and nothing else.
    pub fn radio_receive(&mut self, t: Ps, frame: Frame) {
        if self.powered {
            self.meet(t);
            self.soc.radio.receive(&mut self.soc.s, frame);
        }
    }

    // Memory of the program

    fn put(&mut self, address: u32, data: &[u8]) {
        if data.is_empty() || address == 0 {
            return;
        }
        for (index, byte) in data.iter().enumerate() {
            let place = self.soc.memory(address.wrapping_add(index as u32));
            let place = place.filter(|place| *place < FLASH_AT);
            let written = place.is_some_and(|place| self.soc.mem.write(place, 1, *byte as u32).is_ok());
            if !written {
                let length = data.len();
                self.soc.s.report(
                    Severity::Error,
                    "bad-pointer",
                    format!("the Wi-Fi driver was given {address:#010x} to store {length} bytes: not writable memory"),
                );
                return;
            }
        }
    }

    fn get(&self, address: u32, length: u32) -> Vec<u8> {
        let byte = |index| self.soc.inspect(address.wrapping_add(index), 1).unwrap_or(0) as u8;
        (0..length).map(byte).collect()
    }

    /// A number of up to four bytes, 0 where there is no memory.
    fn number(&self, address: u32, size: u32) -> u32 {
        self.soc.inspect(address, size).unwrap_or(0)
    }

    // Calls from and into the program

    fn argument(&self, index: usize) -> u32 {
        self.cpu.x[10 + index]
    }

    /// Returns from the function that the program has just entered.
    fn finish(&mut self, result: u32) {
        self.cpu.x[10] = result;
        self.cpu.set_pc(self.cpu.x[1]);
    }

    /// Makes calls into the program and then returns `result` from the function that the program
    /// has just entered.
    fn run_script(&mut self, calls: Vec<Call>, result: u32, task: bool) {
        let lengths = calls.iter().filter_map(|call| Some(call.data.as_ref()?.1.len() as u32));
        let room = match task {
            true => TASK_ROOM,
            false => lengths.max().unwrap_or(0).next_multiple_of(16),
        };
        self.make_call(Script {
            stack: self.cpu.x[2],
            back: self.cpu.x[1],
            room,
            calls: calls.into(),
            then: Then::Nothing,
            task,
            result,
        });
    }

    /// Makes the next call of a script, or finishes it.
    fn make_call(&mut self, mut script: Script) {
        let call = match script.calls.pop_front() {
            Some(call) => call,
            None if script.task => self.soc.radio.next_call(),
            None => {
                (self.cpu.x[1], self.cpu.x[2]) = (script.back, script.stack);
                return self.finish(script.result);
            }
        };
        let low = script.low();
        self.cpu.x[2] = low;
        for (index, argument) in call.arguments.iter().enumerate() {
            self.cpu.x[10 + index] = *argument;
        }
        if let Some((argument, data)) = &call.data {
            self.put(low, data);
            self.cpu.x[10 + argument] = low;
        }
        script.then = call.then;
        self.cpu.x[1] = self.soc.radio.program.home + RETURN;
        self.cpu.set_pc(call.function);
        self.soc.radio.scripts.push(script);
    }

    /// The program has come to one of the model's own addresses. False if it has no business
    /// there.
    fn driver_entry(&mut self, entry: u32) -> bool {
        let program = self.soc.radio.program;
        match entry {
            TASK => self.run_script(Vec::new(), OK, true),
            INTERRUPT => {
                self.soc.s.set_irq(ETS_WIFI_MAC_INTR_SOURCE, false);
                let give = Call::new(program.semaphore_give, &[self.soc.radio.semaphore, 0]);
                self.run_script(vec![give.with(1, vec![0; 4]).then(Then::Yield)], OK, false);
            }
            _ => {
                let low = self.cpu.x[2];
                let scripts = &mut self.soc.radio.scripts;
                let Some(index) = scripts.iter().rposition(|script| script.low() == low) else {
                    return false;
                };
                let script = scripts.remove(index);
                self.returned(script);
            }
        }
        true
    }

    /// A call of a script has come back.
    fn returned(&mut self, mut script: Script) {
        let program = self.soc.radio.program;
        let result = self.argument(0);
        match std::mem::replace(&mut script.then, Then::Nothing) {
            Then::Nothing => {}
            Then::Semaphore => self.soc.radio.semaphore = result,
            Then::Buffer => self.soc.radio.buffers.push(result),
            Then::Yield => {
                if self.number(script.low(), 4) != 0 {
                    script.calls.push_back(Call::new(program.yield_from_interrupt, &[]));
                }
            }
            Then::Frame(frame) if result == 0 => {
                let message = || format!("no memory for a received frame of {} bytes: it is lost", frame.len());
                self.soc.s.find(Severity::Warning, "wifi-out-of-memory", 0, message);
            }
            Then::Frame(frame) => {
                self.put(result, &frame);
                script.calls.push_back(match self.soc.radio.receivers[0] {
                    0 => Call::new(program.free, &[result]),
                    receiver => Call::new(receiver, &[result, frame.len() as u32, result]),
                });
            }
            Then::ScanEnd => {
                if self.soc.radio.link == Link::Scanning {
                    script.calls.push_front(self.nap());
                } else {
                    self.soc.radio.scanned(&mut self.soc.s);
                }
            }
        }
        self.make_call(script);
    }

    /// One tick of sleep for a program that waits for the end of a scan.
    fn nap(&self) -> Call {
        Call::new(self.soc.radio.program.task_delay, &[1]).then(Then::ScanEnd)
    }

    /// The program has called a function of the driver.
    fn driver_call(&mut self, name: &'static str) {
        let [first, second, third] = [0, 1, 2].map(|index| self.argument(index));
        // Interface 0 is the station, 1 the access point.
        let interface = (first & 1) as usize;
        let (radio, s) = (&mut self.soc.radio, &mut self.soc.s);
        let program = radio.program;
        // Most settings are refused before `esp_wifi_init`, but take effect all the same.
        let initialized = if radio.initialized { OK } else { NOT_INITIALIZED };
        let connected = if radio.link == Link::Up { OK } else { NOT_CONNECTED };
        let name = name.strip_prefix("esp_wifi_").unwrap_or(name);
        let result = match name {
            "init_internal" => return self.initialize(first),
            "deinit_internal" => {
                if !radio.initialized {
                    return self.finish(NOT_INITIALIZED);
                }
                (radio.initialized, radio.started) = (false, false);
                radio.forget();
                let buffers = std::mem::take(&mut radio.buffers);
                radio.work(s, Call::new(program.task_delete, &[0]));
                let free = |buffer: &u32| Call::new(program.free, &[*buffer]);
                return self.run_script(buffers.iter().map(free).collect(), OK, false);
            }
            "start" => {
                if radio.initialized && !radio.started {
                    radio.start(s);
                }
                initialized
            }
            "stop" => {
                if radio.initialized && radio.started {
                    radio.stop(s);
                }
                initialized
            }
            "connect" => match radio.link {
                _ if !radio.initialized => NOT_INITIALIZED,
                _ if !radio.started => NOT_STARTED,
                _ if radio.mode & 1 == 0 => BAD_MODE,
                _ if radio.ssid().is_empty() => NO_SSID,
                Link::Idle => {
                    radio.scan(s, radio.wanted_channel(), true);
                    OK
                }
                _ => CONNECTED,
            },
            "disconnect" | "internal_issue_disconnect" => {
                if radio.started {
                    radio.leave(s);
                    OK
                } else {
                    NOT_STARTED
                }
            }
            "set_mode" if first > 3 => BAD_MODE,
            "set_mode" => {
                if radio.initialized {
                    radio.mode = first;
                }
                initialized
            }
            "get_mode" => {
                let mode = radio.mode;
                self.put(first, &mode.to_le_bytes());
                initialized
            }
            "set_config" => {
                self.soc.radio.settings[interface] = self.get(second, SETTINGS_SIZE);
                initialized
            }
            "get_config" => {
                let mut settings = radio.settings[interface].clone();
                settings.resize(SETTINGS_SIZE as usize, 0);
                self.put(second, &settings);
                initialized
            }
            "set_mac" => {
                let address = self.get(second, 6);
                self.soc.radio.addresses[interface].copy_from_slice(&address);
                OK
            }
            "get_mac" | "get_macaddr_internal" => {
                let address = radio.addresses[interface];
                self.put(second, &address);
                OK
            }
            "scan_start" => return self.start_scan(first, second & 1 != 0),
            "scan_get_ap_num" => {
                let count = radio.found as u16;
                self.put(first, &count.to_le_bytes());
                OK
            }
            "scan_get_ap_records" => {
                let found = radio.found as u16;
                let record = radio.record();
                let count = found.min(self.number(first, 2) as u16);
                if count > 0 {
                    self.put(second, &record);
                }
                self.put(first, &count.to_le_bytes());
                OK
            }
            "sta_get_ap_info" => {
                if connected == OK {
                    let record = radio.record();
                    self.put(first, &record);
                }
                connected
            }
            "sta_get_rssi" => {
                let strength = radio.access_point.rssi as i32;
                self.put(first, &strength.to_le_bytes());
                connected
            }
            "get_channel" => {
                let channel = radio.channel.max(1);
                self.put(first, &[channel]);
                self.put(second, &[0; 4]);
                OK
            }
            "set_channel" => {
                radio.channel = first as u8;
                OK
            }
            "set_ps" => {
                radio.saving = first;
                if first == 0 && radio.state == RadioState::Off {
                    radio.state = RadioState::Listening;
                }
                radio.plan_quiet(s, radio.active);
                OK
            }
            "get_ps" => {
                let saving = radio.saving;
                self.put(first, &saving.to_le_bytes());
                OK
            }
            // In quarters of a dBm.
            "set_max_tx_power" if !(8..=84).contains(&first) => INVALID_ARGUMENT,
            "set_max_tx_power" => {
                radio.limit = first as f64 / 4.0;
                OK
            }
            "get_max_tx_power" => {
                let limit = (radio.limit * 4.0) as u8;
                self.put(first, &[limit]);
                OK
            }
            "set_sleep_min_active_time" => {
                radio.min_active = first as Ps * US;
                OK
            }
            "internal_reg_rxcb" => {
                radio.receivers[interface] = second;
                OK
            }
            "internal_tx" | "internal_tx_by_ref" => {
                if connected == OK && interface == 0 {
                    let data = self.get(second, third & 0xffff);
                    self.soc.radio.send_data(&mut self.soc.s, data);
                    OK
                } else {
                    NOT_CONNECTED
                }
            }
            "internal_free_rx_buffer" => return self.cpu.set_pc(program.free),
            // Runs a function in the driver's task; here in the caller's.
            "ipc_internal" => {
                let (function, argument) = (self.number(first, 4), self.number(first.wrapping_add(4), 4));
                self.cpu.x[10] = argument;
                return self.cpu.set_pc(function);
            }
            "register_chipv7_phy" => {
                (radio.powered, radio.state) = (true, RadioState::Listening);
                let delay = self.rom_symbols.iter().find(|symbol| symbol.1 == "ets_delay_us");
                match delay {
                    Some(&(delay, _)) if third == FULL_CALIBRATION => {
                        return self.run_script(vec![Call::new(delay, &[CALIBRATION_US])], OK, false);
                    }
                    _ => OK,
                }
            }
            "phy_wakeup_init" => {
                (radio.powered, radio.state) = (true, RadioState::Listening);
                OK
            }
            "phy_close_rf" => {
                radio.powered = false;
                OK
            }
            "esp_now_init" | "esp_now_deinit" => {
                radio.esp_now = name == "esp_now_init";
                OK
            }
            "esp_now_register_send_cb" => {
                radio.esp_now_sent = first;
                OK
            }
            "esp_now_add_peer" => {
                let peer = self.address(first);
                self.soc.radio.peers.push(peer);
                OK
            }
            "esp_now_send" => self.send_esp_now(first, second, third & 0xffff),
            _ => {
                if !name.ends_with("_internal") && !PHY.contains(&name) && !SILENT.contains(&name) {
                    let message = || format!("{name}: reports success, but has no effect here");
                    s.find(Severity::Note, "wifi-call-ignored", self.cpu.pc, message);
                }
                OK
            }
        };
        self.finish(result);
    }

    fn address(&self, at: u32) -> [u8; 6] {
        std::array::from_fn(|index| self.number(at.wrapping_add(index as u32), 1) as u8)
    }

    fn start_scan(&mut self, settings: u32, blocks: bool) {
        let only = match settings {
            0 => 0,
            _ => self.number(settings.wrapping_add(SCAN_CHANNEL), 1) as u8,
        };
        let radio = &mut self.soc.radio;
        if !radio.started {
            return self.finish(NOT_STARTED);
        }
        if matches!(radio.link, Link::Scanning | Link::Joining) {
            return self.finish(BUSY);
        }
        radio.scan_blocks = blocks;
        radio.scan(&mut self.soc.s, only, false);
        let calls = if blocks { vec![self.nap()] } else { Vec::new() };
        self.run_script(calls, OK, false);
    }

    /// To one peer, or to all of them without an address.
    fn send_esp_now(&mut self, to: u32, data: u32, length: u32) -> u32 {
        let only = (to != 0).then(|| self.address(to));
        let data = self.get(data, length);
        let radio = &mut self.soc.radio;
        if !radio.esp_now || !radio.started {
            return ESP_NOW_NOT_INITIALIZED;
        }
        let mut peers = radio.peers.clone();
        peers.retain(|peer| only.is_none_or(|only| only == *peer));
        if peers.is_empty() {
            return ESP_NOW_NOT_FOUND;
        }
        for peer in peers {
            radio.send_esp_now(&mut self.soc.s, peer, &data);
        }
        OK
    }

    /// `esp_wifi_init_internal` with the address of its `wifi_init_config_t`.
    fn initialize(&mut self, settings: u32) {
        if self.soc.radio.initialized {
            return self.finish(OK);
        }
        let event_base = self.number(self.soc.radio.program.event_variable, 4);
        let sleeps = self.number(settings.wrapping_add(DISCONNECTED_SAVING), 1) == 1;
        let core = self.number(settings.wrapping_add(TASK_CORE), 4);
        let buffers = self.number(settings.wrapping_add(RECEIVE_BUFFERS), 4).min(32);
        let address = self.soc.efuse.mac();
        let radio = &mut self.soc.radio;
        (radio.initialized, radio.mode) = (true, 1);
        radio.program.event_base = event_base;
        radio.sleeps_disconnected = sleeps;
        if radio.addresses[0] == [0; 6] {
            radio.addresses = [address; 2];
            radio.addresses[1][5] = address[5].wrapping_add(1);
        }
        let program = radio.program;
        // The receive buffers that the real driver takes at this point.
        let buffer = |_| Call::new(program.malloc, &[RECEIVE_BUFFER]).then(Then::Buffer);
        let mut calls: Vec<Call> = (0..buffers).map(buffer).collect();
        if radio.semaphore == 0 {
            calls.push(Call::new(program.queue_create, &[1, 0, BINARY_SEMAPHORE]).then(Then::Semaphore));
        }
        if !std::mem::replace(&mut radio.has_interrupt, true) {
            let source = ETS_WIFI_MAC_INTR_SOURCE as u32;
            let handler = program.home + INTERRUPT;
            calls.push(Call::new(program.interrupt_allocate, &[source, LEVEL_1, handler, 0, 0]));
        }
        let task = [program.home + TASK, 0, TASK_STACK, 0, TASK_PRIORITY, 0, core];
        calls.push(Call::new(program.task_create, &task).with(1, b"wifi\0".to_vec()));
        self.run_script(calls, OK, false);
    }
}
