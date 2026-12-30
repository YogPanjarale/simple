//! I2S: one unit on the C3 and the C6, two on the S3 and the first ESP32, in the standard
//! (Philips) and left-justified formats with 8 to 32 bits, mono and stereo, fed by DMA: the
//! general DMA on the newer chips, a linked list of the block's own on the ESP32. A transmitter
//! puts bit clock, word select and data on their signals, one event each half bit; while no pad
//! carries any of them, one event each frame does. A receiver samples its data on the rising bit
//! clock and takes the place in the frame from the word select, whether the clock is its own, the
//! transmitter's (`sig_loopback`) or comes from the pads.
//!
//! Missing: PDM, TDM with more than two slots, PCM with companding, the LCD, camera and built-in
//! converter modes, the master clock output, a transmitter that follows an outside clock, the
//! APLL and an outside clock source, the FIFO (data leaves memory at the start of its frame) and
//! its thresholds, the "hung" interrupts.
//!
//! Sources: `soc/i2s_reg.h`, `hal/i2s_ll.h` and `hal/i2s_hal.c` of the four chips, `driver/i2s` and
//! `docs/en/api-reference/peripherals/i2s.rst` of ESP-IDF 5.2.3.

use crate::gdma::{Gdma, Peripheral};
use crate::pins::Pins;
use crate::reg::{Field, Regs};
use crate::regs::*;
use crate::sys::{Model, Source, Sys};
use silicon::chip::{BitWires, Severity};
use silicon::mem::Mem;
use silicon::time::{Ps, SEC};

// Registers of the newer chips, from the start of the block.
const INT_RAW: u32 = 0x0c;
const INT_ST: u32 = 0x10;
const INT_ENA: u32 = 0x14;
const INT_CLR: u32 = 0x18;
const RX_CONF: u32 = 0x20;
const TX_CONF: u32 = 0x24;
const RX_CONF1: u32 = 0x28;
const TX_CONF1: u32 = 0x2c;
const RX_CLKM_CONF: u32 = 0x30;
const TX_CLKM_CONF: u32 = 0x34;
const RX_CLKM_DIV: u32 = 0x38;
const TX_CLKM_DIV: u32 = 0x3c;
const RX_TDM: u32 = 0x50;
const TX_TDM: u32 = 0x54;
const RXEOF_NUM: u32 = 0x64;
const SINGLE_DATA: u32 = 0x68;
const STATE: u32 = 0x6c;

// I2S_TX_CONF and I2S_RX_CONF
const RESET: u32 = 1;
const START: u32 = 1 << 2;
const SLAVE: u32 = 1 << 3;
const MONO: u32 = 1 << 5;
const CHAN_EQUAL: u32 = 1 << 6;
const BIG_ENDIAN: u32 = 1 << 7;
const UPDATE: u32 = 1 << 8;
const MONO_FIRST: u32 = 1 << 9;
const PCM_BYPASS: u32 = 1 << 12;
const STOP_EN: u32 = 1 << 13;
const LEFT_ALIGN: u32 = 1 << 15;
const WS_IDLE_POL: u32 = 1 << 17;
const BIT_ORDER: u32 = 1 << 18;
const PDM_EN: u32 = 1 << 20;
const SIG_LOOPBACK: u32 = 1 << 27;

// I2S_TX_CONF1 and I2S_RX_CONF1
const WS_WIDTH: Field = Field(0, 7);
const BCK_DIV: Field = Field(7, 6);
const BITS_MOD: Field = Field(13, 5);
const CHAN_BITS: Field = Field(24, 5);
const MSB_SHIFT: Field = Field(29, 1);

// I2S_TX_TDM_CTRL
const TOT_CHAN: Field = Field(16, 4);
const SKIP_MASK: u32 = 1 << 20;

// The clock settings. The C6 keeps them in PCR, with the source and the enable lower down.
const DIV_NUM: Field = Field(0, 8);
const CLK_ACTIVE: Field = Field(26, 1);
const CLK_SEL: Field = Field(27, 2);
const C6_DIV_NUM: Field = Field(12, 8);
const C6_CLK_SEL: Field = Field(20, 2);
const C6_CLK_EN: Field = Field(22, 1);
const DIV_Z: Field = Field(0, 9);
const DIV_Y: Field = Field(9, 9);
const DIV_X: Field = Field(18, 9);
const DIV_YN1: Field = Field(27, 1);

// Interrupts of the newer chips
const TX_DONE: u32 = 1 << 1;

// The ESP32's registers
const E_CONF: u32 = 0x08;
const E_FIFO_CONF: u32 = 0x20;
const E_RXEOF_NUM: u32 = 0x24;
const E_SINGLE_DATA: u32 = 0x28;
const E_CONF_CHAN: u32 = 0x2c;
const E_OUT_LINK: u32 = 0x30;
const E_IN_LINK: u32 = 0x34;
const E_OUT_EOF_DES: u32 = 0x38;
const E_IN_EOF_DES: u32 = 0x3c;
const E_LC_CONF: u32 = 0x60;
const E_CONF2: u32 = 0xa8;
const E_CLKM_CONF: u32 = 0xac;
const E_SAMPLE_RATE: u32 = 0xb0;
const E_PDM_CONF: u32 = 0xb4;

// I2S_CONF of the ESP32
const E_TX_RESET: u32 = 1;
const E_RX_RESET: u32 = 1 << 1;
const E_TX_START: u32 = 1 << 4;
const E_RX_START: u32 = 1 << 5;
const E_TX_SLAVE: u32 = 1 << 6;
const E_RX_SLAVE: u32 = 1 << 7;
const E_TX_RIGHT_FIRST: u32 = 1 << 8;
const E_RX_RIGHT_FIRST: u32 = 1 << 9;
const E_TX_MSB_SHIFT: u32 = 1 << 10;
const E_RX_MSB_SHIFT: u32 = 1 << 11;
const E_TX_SHORT_SYNC: u32 = 1 << 12;
const E_RX_MSB_RIGHT: u32 = 1 << 17;
const E_SIG_LOOPBACK: u32 = 1 << 18;

// Its DMA
const LINK_STOP: u32 = 1 << 28;
const LINK_START: u32 = 1 << 29;
const LINK_RESTART: u32 = 1 << 30;
const E_IN_DONE: u32 = 1 << 8;
const E_IN_SUC_EOF: u32 = 1 << 9;
const E_OUT_DONE: u32 = 1 << 11;
const E_OUT_EOF: u32 = 1 << 12;
const E_IN_ERROR: u32 = 1 << 13;
const E_OUT_ERROR: u32 = 1 << 14;
const E_IN_EMPTY: u32 = 1 << 15;
const E_OUT_TOTAL_EOF: u32 = 1 << 16;
const E_DRAM: std::ops::Range<u32> = 0x3ffa_e000..0x4000_0000;

/// How often a transmitter that stands still for want of data looks again.
const LOOK_AGAIN: Ps = 1_000_000_000;

/// The signals of the GPIO matrix. Inputs and outputs have the same numbers except on the ESP32's
/// data lines.
struct Signals {
    /// Bit clock and word select of the transmitter, then of the receiver.
    clocks: [[u8; 2]; 2],
    out: u8,
    input: u8,
}

const NEW: Signals = Signals {
    clocks: [
        [c3::I2SO_BCK_OUT_IDX, c3::I2SO_WS_OUT_IDX],
        [c3::I2SI_BCK_OUT_IDX, c3::I2SI_WS_OUT_IDX],
    ],
    out: c3::I2SO_SD_OUT_IDX,
    input: c3::I2SI_SD_IN_IDX,
};
const S3: [Signals; 2] = [
    Signals {
        clocks: [
            [s3::I2S0O_BCK_OUT_IDX, s3::I2S0O_WS_OUT_IDX],
            [s3::I2S0I_BCK_OUT_IDX, s3::I2S0I_WS_OUT_IDX],
        ],
        out: s3::I2S0O_SD_OUT_IDX,
        input: s3::I2S0I_SD_IN_IDX,
    },
    Signals {
        clocks: [
            [s3::I2S1O_BCK_OUT_IDX, s3::I2S1O_WS_OUT_IDX],
            [s3::I2S1I_BCK_OUT_IDX, s3::I2S1I_WS_OUT_IDX],
        ],
        out: s3::I2S1O_SD_OUT_IDX,
        input: s3::I2S1I_SD_IN_IDX,
    },
];
/// `soc/esp32/i2s_periph.c`: standard mode has its data on lines 23 out and 15 in.
const ESP32: [Signals; 2] = [
    Signals {
        clocks: [
            [esp32::I2S0O_BCK_OUT_IDX, esp32::I2S0O_WS_OUT_IDX],
            [esp32::I2S0I_BCK_OUT_IDX, esp32::I2S0I_WS_OUT_IDX],
        ],
        out: esp32::I2S0O_DATA_OUT23_IDX,
        input: esp32::I2S0I_DATA_IN15_IDX,
    },
    Signals {
        clocks: [
            [esp32::I2S1O_BCK_OUT_IDX, esp32::I2S1O_WS_OUT_IDX],
            [esp32::I2S1I_BCK_OUT_IDX, esp32::I2S1I_WS_OUT_IDX],
        ],
        out: esp32::I2S1O_DATA_OUT23_IDX,
        input: esp32::I2S1I_DATA_IN15_IDX,
    },
];

/// The general DMA, which the ESP32 does not have.
type Dma<'a> = Option<&'a mut Gdma>;

const TX: usize = 0;
const RX: usize = 1;

/// What a direction is set up for, taken from the registers when it starts.
#[derive(Clone, Copy, Default)]
struct Format {
    slot: u32,
    data: u32,
    /// Bit clocks for which the word select is in its first state.
    ws: u32,
    /// The data come one bit clock after the word select (Philips).
    shift: bool,
    /// The first slot, the left one, has the word select high.
    polarity: bool,
    lsb_first: bool,
    left_align: bool,
    big_endian: bool,
    /// Bytes of one sample in memory.
    bytes: u32,
    /// Slots whose samples are in memory.
    active: u32,
    /// Memory holds samples of the silent slots too: they are thrown away.
    skip: bool,
    /// A silent slot repeats the sample before, instead of the register's constant.
    repeat: bool,
    /// The ESP32 sends the samples of a single channel in swapped pairs, or has one of the two on
    /// both slots.
    swap: bool,
    both: Option<usize>,
}

impl Format {
    fn frame(&self) -> u32 {
        2 * self.slot
    }

    /// A sample at the top of 32 bits, as it goes out in its slot.
    fn place(&self, value: u32) -> u32 {
        let value = value & u32::MAX >> (32 - self.data);
        let value = match self.lsb_first {
            true => value.reverse_bits() >> (32 - self.data),
            false => value,
        };
        let top = value << (32 - self.data);
        match self.left_align {
            true => top,
            false => top >> (self.slot - self.data).min(31),
        }
    }

    /// The word select during bit `k` of a frame.
    fn select(&self, k: u32) -> bool {
        ((k + self.shift as u32) % self.frame() >= self.ws) != self.polarity
    }
}

/// The clock of a direction, in half bits.
#[derive(Clone, Copy, Default)]
struct Clock {
    start: Ps,
    /// Picoseconds of half a bit, as a fraction.
    num: u128,
    den: u128,
}

impl Clock {
    fn time(&self, step: u64) -> Ps {
        self.start + (step as u128 * self.num / self.den) as Ps
    }
}

/// What a receiver has of the word under way.
#[derive(Clone, Copy, Default)]
struct Receiver {
    selected: Option<bool>,
    /// The slot, once the start of a left one has been seen.
    slot: Option<bool>,
    bits: u64,
    count: u32,
    /// Bytes since the last end of frame for DMA.
    since: u32,
    /// The ESP32 holds back the first sample of a swapped pair.
    held: Option<u32>,
}

#[derive(Clone, Copy, Default)]
struct Direction {
    on: bool,
    format: Format,
    clock: Clock,
    /// Half bits since the start of the clock.
    step: u64,
    /// The bit of the frame at work.
    bit: u32,
    /// The clock stands still for want of data.
    stalled: bool,
}

/// The ESP32's lists.
#[derive(Clone, Copy, Default)]
struct Link {
    on: bool,
    descriptor: u32,
    position: u32,
    last: u32,
}

pub struct I2s {
    n: usize,
    signals: &'static Signals,
    peripheral: Peripheral,
    r: Regs,
    /// The C6's clock registers, in PCR: transmit settings and divider, receive settings and
    /// divider.
    pcr: [u32; 4],
    raw: u32,
    interrupt: u8,
    directions: [Direction; 2],
    receiver: Receiver,
    /// The samples of the frame going out, at the top of 32 bits each.
    frame: [u32; 2],
    /// The last sample taken from memory, and the second of a swapped pair.
    previous: u32,
    swapped: Option<u32>,
    links: [Link; 2],
    /// The last level of an outside bit clock.
    outside_clock: bool,
    /// Where a frame may hand over rows of bits, and the row under way with its length.
    wires: Option<BitWires>,
    row: (u32, u8),
    /// Of the pins when `wires` was worked out.
    pins_version: u32,
}

/// The sources a direction of a unit asks for events.
fn source(n: usize, direction: usize) -> Source {
    Source::I2s0Tx.plus(2 * n + direction)
}

impl I2s {
    pub fn new(s: &Sys, n: usize) -> I2s {
        let (block, signals, interrupt) = match s.model {
            Model::Esp32 => (
                "I2S",
                &ESP32[n],
                [esp32::ETS_I2S0_INTR_SOURCE, esp32::ETS_I2S1_INTR_SOURCE][n],
            ),
            Model::S3 => ("I2S", &S3[n], [s3::ETS_I2S0_INTR_SOURCE, s3::ETS_I2S1_INTR_SOURCE][n]),
            // The headers call the only unit of these two I2S1 in the interrupt matrix.
            Model::C3 => ("I2S", &NEW, c3::ETS_I2S1_INTR_SOURCE),
            Model::C6 => ("I2S", &NEW, c6::ETS_I2S1_INTR_SOURCE),
        };
        I2s {
            n,
            signals,
            peripheral: [Peripheral::I2s0, Peripheral::I2s1][n],
            r: Regs::new(s.table, block, 0x100),
            // PCR reset values.
            pcr: [0x0040_2000, 0x200, 0x0040_2000, 0x200],
            raw: 0,
            interrupt,
            directions: Default::default(),
            receiver: Receiver::default(),
            frame: [0; 2],
            previous: 0,
            swapped: None,
            links: Default::default(),
            outside_clock: false,
            wires: None,
            row: (0, 0),
            pins_version: u32::MAX,
        }
    }

    pub fn reset(&mut self, s: &mut Sys, pins: &mut Pins) {
        let pcr = self.pcr;
        *self = I2s::new(s, self.n);
        self.pcr = pcr;
        s.cancel(source(self.n, TX));
        s.cancel(source(self.n, RX));
        self.irq(s);
        for signal in self.signals.clocks.iter().flatten().chain([&self.signals.out]) {
            pins.set(s, *signal, false);
        }
    }

    /// PCR_I2S_TX_CLKM_CONF to PCR_I2S_RX_CLKM_DIV_CONF of the C6.
    pub fn set_pcr(&mut self, register: usize, value: u32) {
        self.pcr[register] = value;
    }

    fn old(&self, s: &Sys) -> bool {
        s.model == Model::Esp32
    }

    fn irq(&self, s: &mut Sys) {
        s.set_irq(self.interrupt, self.raw & self.r[INT_ENA] != 0);
    }

    fn raise(&mut self, s: &mut Sys, bits: u32) {
        self.raw |= bits;
        self.irq(s);
    }

    fn unmodelled(&self, s: &mut Sys, key: u32, what: &str) {
        let n = self.n;
        s.find(Severity::Error, "unmodelled-mode", key, || {
            format!("I2S{n}: {what} is not simulated")
        });
    }

    // Settings

    /// Half a bit of a direction in picoseconds, as a fraction. `None` without a clock.
    fn half_bit(&self, s: &mut Sys, direction: usize) -> Option<(u128, u128)> {
        // The source, the divider N + b/a of the master clock, and the bit clock's divider of it.
        let (hz, n, b, a, bck) = if self.old(s) {
            let conf = self.r[E_CLKM_CONF];
            if conf >> 21 & 1 != 0 {
                self.unmodelled(s, E_CLKM_CONF, "the APLL as clock");
                return None;
            }
            let bck = self.r[E_SAMPLE_RATE] >> [0, 6][direction] & 63;
            let a = (conf >> 14 & 63).max(1);
            (160_000_000u64, conf & 0xff, conf >> 8 & 63, a, bck.max(1))
        } else {
            let at = [
                (TX_CLKM_CONF, TX_CLKM_DIV, TX_CONF1),
                (RX_CLKM_CONF, RX_CLKM_DIV, RX_CONF1),
            ][direction];
            let (num, select, on, divider) = match s.model {
                Model::C6 => {
                    let conf = self.pcr[2 * direction];
                    let select = C6_CLK_SEL.get(conf);
                    (
                        C6_DIV_NUM.get(conf),
                        select,
                        C6_CLK_EN.on(conf),
                        self.pcr[2 * direction + 1],
                    )
                }
                _ => {
                    let conf = self.r[at.0];
                    let select = CLK_SEL.get(conf);
                    (DIV_NUM.get(conf), select, CLK_ACTIVE.on(conf), self.r[at.1])
                }
            };
            // XTAL, the C6's 240 MHz PLL, 160 MHz PLL, an outside clock.
            let hz = match (on, select) {
                (true, 0) => s.hz.xtal,
                (true, 1) => 240_000_000,
                (true, 2) => 160_000_000,
                _ => 0,
            };
            // `i2s_ll_tx_set_mclk`: how b/a is packed into x, y, z and yn1.
            let z = DIV_Z.get(divider);
            let (b, a) = match z {
                0 => (0, 1),
                _ => {
                    let a = (DIV_X.get(divider) + 1) * z + DIV_Y.get(divider);
                    (if DIV_YN1.on(divider) { a - z } else { z }, a)
                }
            };
            (hz, num, b, a, BCK_DIV.get(self.r[at.2]) + 1)
        };
        // A whole divider below 2 is not one the hardware has.
        let n = n.max(2);
        (hz != 0).then(|| {
            let master = n as u128 * a as u128 + b as u128;
            (master * bck as u128 * SEC as u128, 2 * hz as u128 * a as u128)
        })
    }

    fn format(&self, s: &mut Sys, direction: usize) -> Format {
        if self.old(s) {
            return self.old_format(s, direction);
        }
        let [conf, conf1, tdm] =
            [[TX_CONF, TX_CONF1, TX_TDM], [RX_CONF, RX_CONF1, RX_TDM]][direction].map(|at| self.r[at]);
        if conf & PDM_EN != 0 {
            self.unmodelled(s, TX_CONF, "PDM");
        } else if TOT_CHAN.get(tdm) != 1 {
            self.unmodelled(s, TX_TDM, "TDM with more or fewer than two slots");
        } else if conf & PCM_BYPASS == 0 {
            self.unmodelled(s, RX_CONF, "PCM companding");
        }
        let data = (BITS_MOD.get(conf1) + 1).max(8);
        let slot = (CHAN_BITS.get(conf1) + 1).max(data);
        let mut active = tdm & 3;
        // A receiver in mono keeps one slot of the two.
        if direction == RX && conf & MONO != 0 && active == 3 {
            active = if conf & MONO_FIRST != 0 { 1 } else { 2 };
        }
        Format {
            slot,
            data,
            ws: WS_WIDTH.get(conf1) + 1,
            shift: MSB_SHIFT.on(conf1),
            polarity: conf & WS_IDLE_POL != 0,
            lsb_first: conf & BIT_ORDER != 0,
            left_align: conf & LEFT_ALIGN != 0,
            big_endian: conf & BIG_ENDIAN != 0,
            bytes: data.div_ceil(8),
            active,
            skip: direction == TX && tdm & SKIP_MASK != 0,
            repeat: conf & CHAN_EQUAL != 0,
            swap: false,
            both: None,
        }
    }

    fn old_format(&self, s: &mut Sys, direction: usize) -> Format {
        let conf = self.r[E_CONF];
        // I2S_CAMERA_EN and I2S_LCD_EN
        if self.r[E_CONF2] & (1 | 1 << 5) != 0 {
            self.unmodelled(s, E_CONF2, "the LCD or camera mode");
        } else if self.r[E_PDM_CONF] & 3 != 0 {
            self.unmodelled(s, E_PDM_CONF, "PDM");
        }
        let rate = self.r[E_SAMPLE_RATE];
        let data = (rate >> [12, 18][direction] & 63).clamp(8, 32);
        let fifo = self.r[E_FIFO_CONF] >> [13, 16][direction] & 7;
        let mode = self.r[E_CONF_CHAN] >> [0, 3][direction] & [7, 3][direction];
        let single = fifo & 1 != 0;
        // `i2s_ll_tx_select_std_slot` and `i2s_ll_rx_select_std_slot`.
        let (active, both) = match (direction, mode) {
            (TX, 3) => (2, None),
            (TX, 4) => (1, None),
            (TX, 1) if single => (3, None),
            (TX, 1) => (3, Some(1)),
            (TX, 2) => (3, Some(0)),
            (RX, 1 | 2) => {
                let left = (mode == 2) == (conf & E_RX_MSB_RIGHT != 0);
                (if left { 1 } else { 2 }, None)
            }
            _ => (3, None),
        };
        let bits = |values: [u32; 2]| conf & values[direction] != 0;
        Format {
            slot: data,
            data,
            ws: if direction == TX && conf & E_TX_SHORT_SYNC != 0 {
                1
            } else {
                data
            },
            shift: bits([E_TX_MSB_SHIFT, E_RX_MSB_SHIFT]),
            polarity: bits([E_TX_RIGHT_FIRST, E_RX_RIGHT_FIRST]),
            lsb_first: false,
            left_align: true,
            big_endian: false,
            bytes: if fifo < 2 { 2 } else { 4 },
            active,
            skip: false,
            // One sample for both slots in the mono "both" setting.
            repeat: single && mode == 1,
            swap: single && data <= 16,
            both,
        }
    }

    fn starting(&mut self, s: &mut Sys, direction: usize) {
        let format = self.format(s, direction);
        let half = self.half_bit(s, direction);
        let d = &mut self.directions[direction];
        d.on = true;
        d.format = format;
        d.step = 0;
        d.bit = 0;
        d.stalled = false;
        let (num, den) = half.unwrap_or((0, 1));
        d.clock = Clock { start: s.now, num, den };
        if half.is_none() {
            let n = self.n;
            s.find(Severity::Warning, "i2s-no-clock", direction as u32, || {
                format!("I2S{n} was started without a clock: nothing moves")
            });
        }
        if direction == TX {
            (self.frame, self.previous, self.swapped) = ([0; 2], 0, None);
        } else {
            self.receiver = Receiver::default();
        }
    }

    /// The receiver has a clock of its own, which the transmitter or the pads do not give.
    fn receives_alone(&self, s: &Sys) -> bool {
        let slave = match self.old(s) {
            true => self.r[E_CONF] & E_RX_SLAVE != 0,
            false => self.r[RX_CONF] & SLAVE != 0,
        };
        !slave
    }

    fn loopback(&self, s: &Sys) -> bool {
        match self.old(s) {
            true => self.r[E_CONF] & E_SIG_LOOPBACK != 0,
            false => self.r[TX_CONF] & SIG_LOOPBACK != 0,
        }
    }

    fn transmits_as_slave(&self, s: &Sys) -> bool {
        match self.old(s) {
            true => self.r[E_CONF] & E_TX_SLAVE != 0,
            false => self.r[TX_CONF] & SLAVE != 0,
        }
    }

    fn start(&mut self, s: &mut Sys, pins: &mut Pins, direction: usize) {
        // The bootloader runs the converter mode without DMA to stir the random numbers
        // (`bootloader_random_enable`): there is nothing to move, and nothing to report.
        // I2S_CAMERA_EN and I2S_LCD_EN.
        if self.old(s) && self.r[E_CONF2] & (1 | 1 << 5) != 0 && !self.links[direction].on {
            return;
        }
        self.starting(s, direction);
        if direction == TX {
            if self.transmits_as_slave(s) {
                self.unmodelled(s, TX_CONF, "a transmitter that follows an outside clock");
                return;
            }
            self.arm(s, TX);
        } else if self.receives_alone(s) {
            self.arm(s, RX);
        } else {
            self.outside_clock = pins.input(self.signals.clocks[RX][0]);
        }
    }

    fn stop(&mut self, s: &mut Sys, direction: usize) {
        self.directions[direction].on = false;
        if direction == TX {
            self.row = (0, 0);
        }
        s.cancel(source(self.n, direction));
    }

    fn arm(&self, s: &mut Sys, direction: usize) {
        let d = &self.directions[direction];
        if d.on && d.clock.num != 0 {
            s.at(source(self.n, direction), d.clock.time(d.step).max(s.now));
        }
    }

    // Events

    /// No pad carries what this unit drives: nothing is there to see single edges.
    fn unseen(&self, pins: &Pins) -> bool {
        let clocks = self.signals.clocks.iter().flatten();
        !clocks.chain([&self.signals.out]).any(|&signal| pins.drives(signal))
    }

    pub fn fire_tx(&mut self, s: &mut Sys, pins: &mut Pins, dma: &mut Dma, mem: &mut Mem) {
        let d = self.directions[TX];
        if !d.on {
            return;
        }
        let (format, k) = (d.format, d.bit);
        let high = d.step % 2 == 1;
        if !high && k == 0 {
            if !self.load(s, dma, mem) {
                if !std::mem::replace(&mut self.directions[TX].stalled, true) && !self.old(s) {
                    self.raise(s, TX_DONE);
                }
                s.after(source(self.n, TX), LOOK_AGAIN);
                return;
            }
            let d = &mut self.directions[TX];
            if std::mem::take(&mut d.stalled) {
                (d.clock.start, d.step) = (s.now, 0);
            }
        }
        let follows = self.directions[RX].on && !self.receives_alone(s) && self.loopback(s);
        if !high && k == 0 && self.unseen(pins) {
            if follows {
                let din = pins.input(self.signals.input);
                for k in 0..format.frame() {
                    self.sample(s, dma, mem, format.select(k), din);
                }
            }
            self.directions[TX].step += 2 * format.frame() as u64;
            return self.arm(s, TX);
        }
        let [clock, select] = self.signals.clocks[TX];
        if self.row.1 > 0 {
            let (bits, count) = std::mem::take(&mut self.row);
            if let Some(wires) = self.wires {
                s.give(wires, bits, count);
            }
            let din = pins.input(self.signals.input);
            for k in (k..k + count as u32).filter(|_| follows) {
                self.sample(s, dma, mem, format.select(k), din);
            }
            self.directions[TX].bit = (k + count as u32) % format.frame();
        } else if high {
            pins.set(s, clock, true);
            if follows {
                let din = pins.input(self.signals.input);
                self.sample(s, dma, mem, format.select(k), din);
            }
            self.directions[TX].bit = (k + 1) % format.frame();
        } else {
            if k == 0 && std::mem::replace(&mut self.pins_version, pins.version) != pins.version {
                self.wires = pins.passing(s, clock, self.signals.out, true);
            }
            let bit = |k: u32| {
                let (slot, bit) = ((k / format.slot) as usize, k % format.slot);
                bit < 32 && self.frame[slot] >> (31 - bit) & 1 != 0
            };
            pins.set(s, select, format.select(k));
            if self.wires.is_some() {
                // All bits with the same word select go out in one row, but for the first: with it
                // a receiver knows that the word before is complete.
                let first = format.select(k) != format.select((k + format.frame() - 1) % format.frame());
                let most = if first { 1 } else { 32 };
                let end = (k..format.frame().min(k + most)).take_while(|next| format.select(*next) == format.select(k));
                let (bits, count) = end.fold((0, 0u8), |(bits, count), k| (bits << 1 | bit(k) as u32, count + 1));
                self.row = (bits, count);
                self.directions[TX].step += 2 * count as u64 - 1;
                return self.arm(s, TX);
            }
            pins.set(s, clock, false);
            pins.set(s, self.signals.out, bit(k));
        }
        self.directions[TX].step += 1;
        self.arm(s, TX);
    }

    pub fn fire_rx(&mut self, s: &mut Sys, pins: &mut Pins, dma: &mut Dma, mem: &mut Mem) {
        let d = self.directions[RX];
        if !d.on {
            return;
        }
        let (format, k) = (d.format, d.bit);
        let high = d.step % 2 == 1;
        if !high && k == 0 && self.unseen(pins) {
            let din = pins.input(self.signals.input);
            for k in 0..format.frame() {
                self.sample(s, dma, mem, format.select(k), din);
            }
            self.directions[RX].step += 2 * format.frame() as u64;
            return self.arm(s, RX);
        }
        let [clock, select] = self.signals.clocks[RX];
        if high {
            pins.set(s, clock, true);
            let din = pins.input(self.signals.input);
            self.sample(s, dma, mem, format.select(k), din);
            self.directions[RX].bit = (k + 1) % format.frame();
        } else {
            pins.set(s, clock, false);
            pins.set(s, select, format.select(k));
        }
        self.directions[RX].step += 1;
        self.arm(s, RX);
    }

    /// A pad changed: for a receiver that follows an outside clock.
    pub fn pad_changed(&mut self, s: &mut Sys, pins: &Pins, dma: &mut Dma, mem: &mut Mem, pad: usize) {
        if !self.directions[RX].on || self.receives_alone(s) || self.loopback(s) {
            return;
        }
        let [clock, select] = self.signals.clocks[RX];
        if pins.in_pad(clock) != Ok(pad) {
            return;
        }
        let high = pins.input(clock);
        if std::mem::replace(&mut self.outside_clock, high) != high && high {
            let (ws, din) = (pins.input(select), pins.input(self.signals.input));
            self.sample(s, dma, mem, ws, din);
        }
    }

    // Data going out

    /// Takes the samples of the next frame from memory. False if the clock has to wait for them.
    fn load(&mut self, s: &mut Sys, dma: &mut Dma, mem: &mut Mem) -> bool {
        let format = self.directions[TX].format;
        let stop = !self.old(s) && self.r[TX_CONF] & STOP_EN != 0;
        let constant = self.r[if self.old(s) { E_SINGLE_DATA } else { SINGLE_DATA }];
        let mut any = false;
        for slot in 0..2 {
            let active = format.active >> slot & 1 != 0;
            let repeats = format.repeat && slot == 1 && self.old(s);
            let value = if repeats {
                self.previous
            } else if active || format.skip {
                match self.next_sample(s, dma, mem) {
                    Some(value) => {
                        any = true;
                        if active {
                            self.previous = value;
                            value
                        } else if format.repeat {
                            self.previous
                        } else {
                            constant
                        }
                    }
                    // Nothing left. What a transmitter then sends is not documented: silence.
                    None if stop && !any => return false,
                    None => 0,
                }
            } else if format.repeat {
                self.previous
            } else {
                constant
            };
            self.frame[slot] = value;
        }
        if let Some(from) = format.both {
            self.frame = [self.frame[from]; 2];
        }
        self.frame = self.frame.map(|value| format.place(value));
        true
    }

    /// The next sample of memory, the low bits of the result.
    fn next_sample(&mut self, s: &mut Sys, dma: &mut Dma, mem: &mut Mem) -> Option<u32> {
        let format = self.directions[TX].format;
        if let Some(value) = self.swapped.take() {
            return Some(value);
        }
        let value = self.read_sample(s, dma, mem, format)?;
        if format.swap {
            let second = self.read_sample(s, dma, mem, format).unwrap_or(0);
            self.swapped = Some(value);
            return Some(second);
        }
        Some(value)
    }

    fn read_sample(&mut self, s: &mut Sys, dma: &mut Dma, mem: &mut Mem, format: Format) -> Option<u32> {
        let count = format.bytes as usize;
        let mut bytes = Vec::with_capacity(count);
        if self.old(s) {
            self.pull(s, mem, count, &mut bytes);
        } else if let Some(dma) = dma.as_deref_mut() {
            dma.take(s, mem, self.peripheral, count, &mut bytes);
        }
        if bytes.is_empty() {
            return None;
        }
        let mut word = [0; 4];
        word[..bytes.len()].copy_from_slice(&bytes);
        if format.big_endian {
            word[..count].reverse();
        }
        let value = u32::from_le_bytes(word);
        // The ESP32 keeps a sample at the top of its two or four bytes.
        Some(match self.old(s) {
            true => value >> (8 * format.bytes - format.data),
            false => value,
        })
    }

    // Data coming in

    /// The levels of word select and data at a rising bit clock.
    fn sample(&mut self, s: &mut Sys, dma: &mut Dma, mem: &mut Mem, select: bool, data: bool) {
        let format = self.directions[RX].format;
        let second = select != format.polarity;
        let receiver = &mut self.receiver;
        let changed = receiver.selected.is_some_and(|last| last != second);
        receiver.selected = Some(second);
        let push = |receiver: &mut Receiver| {
            if receiver.count < 64 {
                receiver.bits = receiver.bits << 1 | data as u64;
                receiver.count += 1;
            }
        };
        // With the Philips shift the bit at the change is the last one of the word before.
        if format.shift {
            push(receiver);
        }
        if changed {
            let word = receiver.slot.map(|slot| (slot, receiver.bits, receiver.count));
            receiver.slot = (receiver.slot.is_some() || !second).then_some(second);
            (receiver.bits, receiver.count) = (0, 0);
            if !format.shift {
                push(receiver);
            }
            if let Some((slot, bits, count)) = word.filter(|word| word.2 > 0) {
                self.word(s, dma, mem, slot, bits, count);
            }
        } else if !format.shift {
            push(receiver);
        }
    }

    /// A slot has arrived.
    fn word(&mut self, s: &mut Sys, dma: &mut Dma, mem: &mut Mem, slot: bool, bits: u64, count: u32) {
        let format = self.directions[RX].format;
        if format.active >> slot as u32 & 1 == 0 {
            return;
        }
        let data = format.data;
        let value = if count < data {
            bits << (data - count)
        } else if format.left_align {
            bits >> (count - data)
        } else {
            bits
        };
        let mut value = value as u32 & u32::MAX >> (32 - data);
        if format.lsb_first {
            value = value.reverse_bits() >> (32 - data);
        }
        if self.old(s) {
            value <<= 8 * format.bytes - data;
            if format.swap {
                match self.receiver.held.take() {
                    None => return self.receiver.held = Some(value),
                    Some(first) => {
                        self.store(s, dma, mem, value);
                        value = first;
                    }
                }
            }
        }
        self.store(s, dma, mem, value);
    }

    fn store(&mut self, s: &mut Sys, dma: &mut Dma, mem: &mut Mem, value: u32) {
        let format = self.directions[RX].format;
        let count = format.bytes as usize;
        let mut bytes = value.to_le_bytes();
        if format.big_endian {
            bytes[..count].reverse();
        }
        self.receiver.since += format.bytes;
        let old = self.old(s);
        // I2S_RXEOF_NUM: bytes for the newer chips, as their driver sets it (the S3's header speaks
        // of samples), words for the ESP32 (`i2s_ll_rx_set_eof_num`).
        let limit = match old {
            true => self.r[E_RXEOF_NUM].saturating_mul(4),
            false => self.r[RXEOF_NUM],
        };
        let end = self.receiver.since >= limit;
        if end {
            self.receiver.since = 0;
        }
        if old {
            self.push(s, mem, &bytes[..count], end);
        } else if let Some(dma) = dma.as_deref_mut() {
            dma.give(s, mem, self.peripheral, &bytes[..count], end);
        }
    }

    // The ESP32's lists, of the same make as those of the general DMA

    fn descriptor(&mut self, s: &mut Sys, mem: &Mem, side: usize) -> Option<[u32; 3]> {
        let at = self.links[side].descriptor;
        let words = [0, 4, 8].map(|offset| mem.read(at.wrapping_add(offset), 4).ok());
        match words {
            [Some(flags), Some(buffer), Some(next)] if E_DRAM.contains(&at) => Some([flags, buffer, next]),
            _ => {
                self.refuse(s, side, at);
                None
            }
        }
    }

    fn refuse(&mut self, s: &mut Sys, side: usize, address: u32) {
        let n = self.n;
        s.find(Severity::Error, "dma-address", address, || {
            format!("I2S{n}: DMA was given {address:#010x}, which it cannot reach")
        });
        self.links[side].on = false;
        self.raise(s, [E_OUT_ERROR, E_IN_ERROR][side]);
    }

    /// Goes to the next descriptor. False at the end of the list.
    fn go_on(&mut self, side: usize, next: u32) -> bool {
        let link = &mut self.links[side];
        (link.position, link.last) = (0, link.descriptor);
        link.on = next != 0;
        if link.on {
            link.descriptor = next;
        }
        link.on
    }

    fn pull(&mut self, s: &mut Sys, mem: &mut Mem, count: usize, to: &mut Vec<u8>) {
        let mut empty = 0;
        while self.links[TX].on && to.len() < count && empty < 1024 {
            let link = self.links[TX];
            let Some([flags, buffer, next]) = self.descriptor(s, mem, TX) else {
                return;
            };
            let length = flags >> 12 & 0xfff;
            let part = (count - to.len()).min(length.saturating_sub(link.position) as usize);
            let from = buffer.wrapping_add(link.position);
            if part > 0 && !E_DRAM.contains(&from) {
                return self.refuse(s, TX, from);
            }
            to.extend((0..part as u32).map(|index| mem.read(from + index, 1).unwrap_or(0) as u8));
            empty = if part == 0 { empty + 1 } else { 0 };
            self.links[TX].position += part as u32;
            if self.links[TX].position < length {
                return;
            }
            let mut events = E_OUT_DONE;
            if flags & 1 << 30 != 0 {
                events |= E_OUT_EOF;
                self.r[E_OUT_EOF_DES] = link.descriptor;
            }
            if !self.go_on(TX, next) {
                events |= E_OUT_TOTAL_EOF;
            }
            self.raise(s, events);
        }
    }

    fn push(&mut self, s: &mut Sys, mem: &mut Mem, data: &[u8], end: bool) {
        let link = self.links[RX];
        if !link.on {
            return self.raise(s, E_IN_EMPTY);
        }
        let Some([flags, buffer, next]) = self.descriptor(s, mem, RX) else {
            return;
        };
        let size = flags & 0xfff;
        let to = buffer.wrapping_add(link.position);
        if !E_DRAM.contains(&to) || mem.load(to, data).is_err() {
            return self.refuse(s, RX, to);
        }
        let position = link.position + data.len() as u32;
        if position < size && !end {
            self.links[RX].position = position;
            return;
        }
        // Handed back to the program.
        let flags = size | position << 12 | if end { 1 << 30 } else { 0 };
        if mem.write(link.descriptor, 4, flags).is_err() {
            return self.refuse(s, RX, link.descriptor);
        }
        let mut events = E_IN_DONE;
        if end {
            events |= E_IN_SUC_EOF;
            self.r[E_IN_EOF_DES] = link.descriptor;
        }
        self.go_on(RX, next);
        self.raise(s, events);
    }

    /// I2S_OUT_LINK and I2S_IN_LINK.
    fn link_command(&mut self, mem: &Mem, side: usize, value: u32) {
        let link = &mut self.links[side];
        if value & LINK_STOP != 0 {
            link.on = false;
        }
        if value & LINK_START != 0 {
            *link = Link {
                on: true,
                descriptor: 0x3ff0_0000 | value & 0xf_ffff,
                ..Link::default()
            };
        }
        if value & LINK_RESTART != 0 && !link.on {
            let next = mem.read(link.last.wrapping_add(8), 4).unwrap_or(0);
            if next != 0 {
                (link.descriptor, link.position, link.on) = (next, 0, true);
            }
        }
    }

    // Registers

    pub fn read(&self, s: &Sys, offset: u32) -> u32 {
        match offset {
            INT_RAW => self.raw,
            INT_ST => self.raw & self.r[INT_ENA],
            INT_CLR => 0,
            // I2S_TX_IDLE
            STATE if !self.old(s) => !self.directions[TX].on as u32,
            E_OUT_LINK | E_IN_LINK if self.old(s) => {
                let side = if offset == E_OUT_LINK { TX } else { RX };
                self.r[offset] & 0xf_ffff | (!self.links[side].on as u32) << 31
            }
            _ => self.r[offset],
        }
    }

    pub fn write(&mut self, s: &mut Sys, pins: &mut Pins, mem: &Mem, offset: u32, value: u32) {
        if offset == INT_CLR {
            self.raw &= !value;
            return self.irq(s);
        }
        let old = self.r.store(offset, value);
        let changed = |bit: u32| (value & !old & bit != 0, old & !value & bit != 0);
        if self.old(s) {
            match offset {
                E_CONF => {
                    for (direction, start, reset) in [(TX, E_TX_START, E_TX_RESET), (RX, E_RX_START, E_RX_RESET)] {
                        let (started, stopped) = changed(start);
                        if started {
                            self.start(s, pins, direction);
                        } else if stopped || value & reset != 0 {
                            self.stop(s, direction);
                        }
                    }
                }
                E_OUT_LINK => self.link_command(mem, TX, value),
                E_IN_LINK => self.link_command(mem, RX, value),
                E_LC_CONF => {
                    // I2S_IN_RST and I2S_OUT_RST
                    for (side, bit) in [(RX, 1), (TX, 2)] {
                        if value & bit != 0 {
                            self.links[side] = Link::default();
                        }
                    }
                }
                _ => {}
            }
        } else if offset == TX_CONF || offset == RX_CONF {
            let direction = if offset == TX_CONF { TX } else { RX };
            // The hardware takes the settings over and clears the bit.
            self.r[offset] &= !UPDATE;
            let (started, stopped) = changed(START);
            if stopped || value & RESET != 0 {
                self.stop(s, direction);
            } else if started {
                self.start(s, pins, direction);
            }
        }
        self.irq(s);
    }
}
