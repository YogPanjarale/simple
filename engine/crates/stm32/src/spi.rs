//! SPI master and slave, edge by edge on the pins.

use crate::base::NO_PIN;
use crate::bus::{cd, fld, Bus};
use crate::data::{Data, Dev, Sig, MISO, MOSI, NSS, SCK};
use crate::gpio::Mode;
use crate::part::Kind;
use crate::regs::*;
use silicon::chip::{BitRow, BitWires, Severity};

pub struct Spi {
    pub n: u8,
    apb2: bool,
    irq: Option<usize>,
    req_tx: u128,
    req_rx: u128,

    cr1: u32,
    cr2: u32,
    sr: u32,
    i2scfgr: u32,
    i2spr: u32,
    crcpr: u32,
    crc: [u32; 2],

    tdr: Option<u32>,
    rdr: u32,
    /// Word on the wire, whether it is the CRC, and the board's answer.
    word: Option<u32>,
    is_crc: bool,
    crc_due: bool,
    /// Master: clock edges done in this word, cycles between two, the clock and the bits read.
    edge: u32,
    half: u64,
    sck: bool,
    read: u32,
    /// Nothing is read, or on MOSI in one-wire mode.
    from: Option<u8>,
    ovr_seen: bool,
    /// Data line level after the last word.
    mosi: bool,
    /// The byte under way goes out as one row of bits on these pins, and the last bit handed over,
    /// which the data line has at the end.
    row: Option<BitWires>,
    last: Option<bool>,
    /// Slave: bits in, bits out, count, and the level driven on MISO.
    sin: u32,
    sout: u32,
    count: u32,
    miso: bool,
}

impl Spi {
    pub fn new(n: u8, d: &Data) -> Spi {
        let name = format!("SPI{n}");
        Spi {
            n,
            apb2: matches!(n, 1 | 4 | 5 | 6),
            irq: d.irq(&name),
            req_tx: d.req(&format!("{name}_TX")),
            req_rx: d.req(&format!("{name}_RX")),
            cr1: 0,
            cr2: 0,
            sr: SPI_SR_TXE,
            i2scfgr: 0,
            i2spr: 2,
            crcpr: 7,
            crc: [0; 2],
            tdr: None,
            rdr: 0,
            word: None,
            is_crc: false,
            crc_due: false,
            edge: 0,
            half: 0,
            sck: false,
            read: 0,
            from: None,
            ovr_seen: false,
            mosi: false,
            row: None,
            last: None,
            sin: 0,
            sout: 0,
            count: 0,
            miso: true,
        }
    }
    pub fn on(&self) -> bool {
        self.cr1 & SPI_CR1_SPE != 0
    }
    fn master(&self) -> bool {
        self.cr1 & SPI_CR1_MSTR != 0
    }
    fn bits(&self) -> u32 {
        if self.cr1 & SPI_CR1_DFF != 0 {
            16
        } else {
            8
        }
    }
    /// The master clocks without being given data.
    fn receive_only(&self) -> bool {
        self.cr1 & SPI_CR1_RXONLY != 0 && self.cr1 & SPI_CR1_BIDIMODE == 0
            || self.cr1 & SPI_CR1_BIDIMODE != 0 && self.cr1 & SPI_CR1_BIDIOE == 0
    }
    fn transmit_only(&self) -> bool {
        self.cr1 & SPI_CR1_BIDIMODE != 0 && self.cr1 & SPI_CR1_BIDIOE != 0
    }
    /// The bit that goes out as number `k` of a word.
    fn bit_of(&self, word: u32, k: u32) -> bool {
        word >> if self.cr1 & SPI_CR1_LSBFIRST != 0 {
            k
        } else {
            self.bits() - 1 - k
        } & 1
            != 0
    }
    /// Shift a word through a CRC register.
    fn crc_step(&mut self, k: usize, w: u32) {
        if self.cr1 & SPI_CR1_CRCEN == 0 {
            return;
        }
        let n = self.bits();
        let mask = if n == 16 { 0xffff } else { 0xff };
        let mut c = self.crc[k];
        for b in (0..n).rev() {
            let bit = if self.cr1 & SPI_CR1_LSBFIRST != 0 {
                w >> (n - 1 - b)
            } else {
                w >> b
            } & 1;
            let top = c >> (n - 1) & 1;
            c = (c << 1) & mask ^ if top ^ bit != 0 { self.crcpr & mask } else { 0 };
        }
        self.crc[k] = c;
    }
}

impl Bus {
    pub fn spi_reset(&mut self, i: usize) {
        self.spi[i] = Spi::new(self.spi[i].n, self.d);
        self.disarm(cd::SPI + i);
        self.spi_flags(i);
        self.spi_pads(i);
    }

    fn spi_flags(&mut self, i: usize) {
        let s = &self.spi[i];
        let (sr, c2) = (s.sr, s.cr2);
        let err = SPI_SR_OVR | SPI_SR_MODF | SPI_SR_CRCERR | SPI_SR_UDR;
        let on = sr & SPI_SR_TXE != 0 && c2 & SPI_CR2_TXEIE != 0
            || sr & SPI_SR_RXNE != 0 && c2 & SPI_CR2_RXNEIE != 0
            || sr & err != 0 && c2 & SPI_CR2_ERRIE != 0;
        let (rt, rr) = (s.req_tx, s.req_rx);
        let l = |c: bool, m: u128| if c { m } else { 0 };
        let set = l(c2 & SPI_CR2_TXDMAEN != 0 && sr & SPI_SR_TXE != 0, rt)
            | l(c2 & SPI_CR2_RXDMAEN != 0 && sr & SPI_SR_RXNE != 0, rr);
        self.dreq = self.dreq & !(rt | rr) | set;
        if let Some(n) = s.irq {
            self.set_irq(n, on);
        }
    }

    fn spi_pads(&mut self, i: usize) {
        let n = self.spi[i].n;
        for f in [SCK, MISO, MOSI, NSS] {
            for p in self.gpio.out_pins(Dev::Spi, n, f).collect::<Vec<_>>() {
                self.refresh_pad(p);
            }
        }
    }

    /// Resting level of an SPI output. A disabled SPI drives nothing.
    pub fn spi_level(&mut self, sig: Sig) -> Option<bool> {
        if sig.dev != Dev::Spi {
            return None;
        }
        let s = self.spi.iter().find(|s| s.n == sig.n)?;
        if !s.on() {
            return None;
        }
        let bidi_in = s.receive_only() && s.cr1 & SPI_CR1_BIDIMODE != 0;
        match (sig.f, s.master()) {
            (SCK, true) => Some((s.cr1 & SPI_CR1_CPOL != 0) != s.sck),
            (MOSI, true) => (!bidi_in).then_some(s.mosi),
            (NSS, true) => (s.cr1 & SPI_CR1_SSM == 0 && s.cr2 & SPI_CR2_SSOE != 0).then_some(false),
            (MISO, false) => (self.spi_selected(s) && !s.receive_only()).then_some(s.miso),
            _ => None,
        }
    }
    fn spi_selected(&self, s: &Spi) -> bool {
        if s.cr1 & SPI_CR1_SSM != 0 {
            s.cr1 & SPI_CR1_SSI == 0
        } else {
            !self.gpio.in_level(Dev::Spi, s.n, NSS, true)
        }
    }

    /// Start the next word of a master if there is one.
    fn spi_start(&mut self, i: usize) {
        let s = &self.spi[i];
        if s.word.is_some() || !s.on() || !s.master() || s.i2scfgr & SPI_I2SCFGR_I2SMOD != 0 {
            return;
        }
        let n = s.n;
        let div = self.rcc.div(s.apb2) as u64;
        let s = &mut self.spi[i];
        let bits = s.bits();
        let mask = (1u32 << bits) - 1;
        let tx = if s.receive_only() {
            mask
        } else if s.crc_due && s.tdr.is_none() {
            s.crc_due = false;
            s.is_crc = true;
            s.crc[0]
        } else if let Some(v) = s.tdr.take() {
            s.sr |= SPI_SR_TXE;
            v & mask
        } else {
            return;
        };
        if !s.is_crc {
            s.crc_step(0, tx);
        }
        s.word = Some(tx);
        s.sr |= SPI_SR_BSY;
        let bidi = s.cr1 & SPI_CR1_BIDIMODE != 0;
        s.from = if !bidi {
            Some(MISO)
        } else if s.receive_only() {
            Some(MOSI)
        } else {
            None
        };
        s.half = div << fld(s.cr1, SPI_CR1_BR);
        (s.edge, s.sck, s.read, s.row) = (0, false, 0, None);
        if self.spi_passing(i).is_none() {
            let s = &mut self.spi[i];
            s.last = None;
            if s.cr1 & SPI_CR1_CPHA == 0 {
                s.mosi = s.bit_of(tx, 0);
            }
        }
        self.spi_arm(i);
        self.refresh_signal(Dev::Spi, n, MOSI);
        self.spi_flags(i);
    }

    /// The clock and data pins of a master, if the byte that begins may go out as one row of bits:
    /// each signal drives one push-pull pin, nothing inside the chip listens there, and nothing is
    /// read from a pin.
    fn spi_passing(&self, i: usize) -> Option<BitWires> {
        // Nearly always there is nothing to look at.
        if self.passing.is_empty() {
            return None;
        }
        let s = &self.spi[i];
        if s.from.is_some_and(|f| self.gpio.in_pin(Dev::Spi, s.n, f) != NO_PIN) {
            return None;
        }
        let only = |f| {
            let mut pins = self.gpio.out_pins(Dev::Spi, s.n, f);
            let (pin, None) = (pins.next()?, pins.next()) else {
                return None;
            };
            let c = self.gpio.cfg[pin as usize];
            (c.mode == Mode::Af && !c.od && !self.pin_heard(pin, Dev::Spi, s.n)).then_some(pin)
        };
        let wires = BitWires {
            clock: only(SCK)?,
            data: only(MOSI)?,
            rising: (s.cr1 & SPI_CR1_CPOL != 0) == (s.cr1 & SPI_CR1_CPHA != 0),
        };
        self.passing.contains(&wires).then_some(wires)
    }

    /// Waits for the next clock edge, or for the last one that samples in a row.
    fn spi_arm(&mut self, i: usize) {
        let row = match self.spi[i].edge % 16 {
            0 => self.spi_passing(i),
            _ => None,
        };
        let s = &mut self.spi[i];
        s.row = row;
        let edges = match row {
            Some(_) => 15 + (s.cr1 & SPI_CR1_CPHA != 0) as u64,
            None => 1,
        };
        let at = self.now + edges * s.half;
        self.arm(cd::SPI + i, at);
    }

    /// Hands over the eight bits of a byte, at the moment of the last one.
    fn spi_row(&mut self, i: usize, tx: u32, wires: BitWires) {
        let s = &mut self.spi[i];
        let (first, mut row) = (s.edge / 2, 0);
        for bit in first..first + 8 {
            row = row << 1 | s.bit_of(tx, bit) as u32;
            let place = if s.cr1 & SPI_CR1_LSBFIRST != 0 {
                bit
            } else {
                s.bits() - 1 - bit
            };
            // No pin is read: the input rests high.
            s.read |= 1 << place;
        }
        s.last = Some(row & 1 != 0);
        s.edge += 15 + (s.cr1 & SPI_CR1_CPHA != 0) as u32;
        self.rows.push(BitRow {
            t: self.ps(),
            wires,
            bits: row,
            count: 8,
        });
        if 1u128.checked_shl(wires.clock as u32).unwrap_or(0) & self.stop_pins != 0 {
            self.stop_hit = Some(wires.clock);
            self.end = true;
        }
    }

    /// The next clock edge of a master.
    pub fn spi_due(&mut self, i: usize) {
        let s = &mut self.spi[i];
        let Some(tx) = s.word else { return };
        if let Some(wires) = s.row.take() {
            let n = s.n;
            self.spi_row(i, tx, wires);
            let s = &self.spi[i];
            return match s.edge == 2 * s.bits() {
                true => self.spi_word_done(i, n),
                false => self.spi_arm(i),
            };
        }
        let (n, bits, bit) = (s.n, s.bits(), s.edge / 2);
        // The first edge of each clock reads, or with CPHA the second.
        let samples = s.edge.is_multiple_of(2) == (s.cr1 & SPI_CR1_CPHA == 0);
        if samples {
            let place = if s.cr1 & SPI_CR1_LSBFIRST != 0 {
                bit
            } else {
                bits - 1 - bit
            };
            let level = s.from.is_none_or(|f| self.gpio.in_level(Dev::Spi, n, f, true));
            self.spi[i].read |= (level as u32) << place;
        }
        let s = &mut self.spi[i];
        // Away from rest after every even edge.
        s.sck = s.edge.is_multiple_of(2);
        s.edge += 1;
        let next = s.edge / 2;
        let moves = !samples && next < bits;
        let done = s.edge == 2 * bits;
        // A row that comes next brings this bit along.
        let moves = moves && !(next.is_multiple_of(8) && self.spi_passing(i).is_some());
        let s = &mut self.spi[i];
        if moves {
            s.mosi = s.bit_of(tx, next);
        }
        if moves {
            self.refresh_signal(Dev::Spi, n, MOSI);
        }
        self.refresh_signal(Dev::Spi, n, SCK);
        match done {
            true => self.spi_word_done(i, n),
            false => self.spi_arm(i),
        }
    }

    fn spi_word_done(&mut self, i: usize, n: u8) {
        let s = &mut self.spi[i];
        s.word = None;
        let (v, tx_only) = (s.read, s.transmit_only());
        if std::mem::take(&mut s.is_crc) {
            if v != s.crc[1] && !tx_only {
                s.sr |= SPI_SR_CRCERR;
            }
        } else if !tx_only {
            s.crc_step(1, v);
        }
        if !tx_only {
            self.spi_received(i, v);
        }
        self.spi_start(i);
        let s = &mut self.spi[i];
        if s.word.is_none() {
            s.sr &= !SPI_SR_BSY;
            if let Some(last) = s.last.take() {
                s.mosi = last;
                self.refresh_signal(Dev::Spi, n, MOSI);
            }
        }
        self.spi_flags(i);
    }

    fn spi_received(&mut self, i: usize, v: u32) {
        let s = &mut self.spi[i];
        if s.sr & SPI_SR_RXNE != 0 {
            // The unread word stays; the new one is lost.
            s.sr |= SPI_SR_OVR;
            s.ovr_seen = false;
        } else {
            s.rdr = v;
            s.sr |= SPI_SR_RXNE;
        }
    }

    // ---- slave ---------------------------------------------------------------

    /// The first clock edge moves the waiting word into the slave's shifter.
    fn spi_slave_load(&mut self, i: usize) {
        self.spi_slave_front(i);
        let s = &mut self.spi[i];
        s.sin = 0;
        // Without new data the old word goes out again.
        s.sout = s.tdr.take().unwrap_or(s.rdr);
        s.sr |= SPI_SR_TXE | SPI_SR_BSY;
        self.spi_flags(i);
    }
    /// Before that, MISO shows the first bit of the waiting word.
    fn spi_slave_front(&mut self, i: usize) {
        let s = &mut self.spi[i];
        let w = s.tdr.unwrap_or(s.rdr);
        s.count = 0;
        s.miso = if s.cr1 & SPI_CR1_LSBFIRST != 0 {
            w
        } else {
            w >> (s.bits() - 1)
        } & 1
            != 0;
    }
    fn spi_miso(&mut self, i: usize) {
        for p in self.gpio.out_pins(Dev::Spi, self.spi[i].n, MISO).collect::<Vec<_>>() {
            self.refresh_pad(p);
        }
    }

    pub fn spi_input(&mut self, n: u8, f: u8, high: bool) {
        let Some(i) = self.spi.iter().position(|s| s.n == n) else {
            return;
        };
        let s = &self.spi[i];
        if !s.on() || !self.is_on(Kind::Spi, i) {
            return;
        }
        if s.master() {
            // Another master pulls this one's select line low.
            if f == NSS && !high && s.cr1 & SPI_CR1_SSM == 0 && s.cr2 & SPI_CR2_SSOE == 0 {
                self.spi_mode_fault(i);
            }
            return;
        }
        if f == NSS && s.cr1 & SPI_CR1_SSM == 0 {
            if !high {
                self.spi_slave_front(i);
            }
            self.spi_miso(i);
            self.spi_flags(i);
            return;
        }
        if f != SCK || !self.spi_selected(s) {
            return;
        }
        let (cpol, cpha) = (s.cr1 & SPI_CR1_CPOL != 0, s.cr1 & SPI_CR1_CPHA != 0);
        let leading = high != cpol;
        let bits = s.bits();
        let lsb = s.cr1 & SPI_CR1_LSBFIRST != 0;
        if leading != cpha {
            // Sampling edge.
            let b = self.gpio.in_level(Dev::Spi, n, MOSI, true) as u32;
            if s.count == 0 && !cpha {
                self.spi_slave_load(i);
            }
            let s = &mut self.spi[i];
            s.sin |= b << if lsb { s.count } else { bits - 1 - s.count };
            s.count += 1;
            if s.count == bits {
                let v = s.sin;
                s.count = 0;
                s.sr &= !SPI_SR_BSY;
                s.crc_step(1, v);
                self.spi_received(i, v);
                self.spi_flags(i);
            }
        } else {
            if s.count == 0 {
                if cpha {
                    self.spi_slave_load(i)
                } else {
                    self.spi_slave_front(i)
                }
            } else {
                let s = &mut self.spi[i];
                s.miso = s.sout >> if lsb { s.count } else { bits - 1 - s.count } & 1 != 0;
            }
            self.spi_miso(i);
        }
    }

    fn spi_mode_fault(&mut self, i: usize) {
        let s = &mut self.spi[i];
        s.sr |= SPI_SR_MODF;
        s.cr1 &= !(SPI_CR1_SPE | SPI_CR1_MSTR);
        let n = s.n;
        self.find(
            Severity::Error,
            "spi-mode-fault",
            n as u32,
            "RM0008 25.3.10 / RM0090 28.3.10: master mode fault",
            |_| {
                format!(
                    "SPI{n} is a master but its NSS input is low; it switches itself off (set SSM and SSI, or SSOE)"
                )
            },
        );
        self.spi_flags(i);
        self.spi_pads(i);
    }

    // ---- registers -----------------------------------------------------------

    pub fn spi_read(&mut self, i: usize, off: u32) -> Option<u32> {
        let s = &mut self.spi[i];
        Some(match off {
            O_SPI_CR1 => s.cr1,
            O_SPI_CR2 => s.cr2,
            O_SPI_SR => {
                let v = s.sr;
                if s.ovr_seen {
                    // DR read, then SR read: overrun is over.
                    s.sr &= !SPI_SR_OVR;
                    s.ovr_seen = false;
                    self.spi_flags(i);
                }
                v
            }
            O_SPI_DR => {
                let v = s.rdr;
                s.sr &= !SPI_SR_RXNE;
                s.ovr_seen = s.sr & SPI_SR_OVR != 0;
                self.spi_flags(i);
                v
            }
            O_SPI_CRCPR => s.crcpr,
            O_SPI_RXCRCR => s.crc[1],
            O_SPI_TXCRCR => s.crc[0],
            O_SPI_I2SCFGR => s.i2scfgr,
            O_SPI_I2SPR => s.i2spr,
            _ => return None,
        })
    }

    pub fn spi_write(&mut self, i: usize, off: u32, v: u32) -> bool {
        let s = &mut self.spi[i];
        let n = s.n;
        match off {
            O_SPI_CR1 => {
                let old = s.cr1;
                s.cr1 = v & 0xffff;
                if s.cr1 & SPI_CR1_CRCEN != 0 && old & SPI_CR1_CRCEN == 0 {
                    s.crc = [0; 2];
                }
                if v & SPI_CR1_CRCNEXT != 0 && old & SPI_CR1_CRCNEXT == 0 {
                    s.crc_due = true;
                }
                // Writing CR1 after reading SR clears MODF.
                s.sr &= !SPI_SR_MODF;
                if !s.on() && old & SPI_CR1_SPE != 0 && s.word.take().is_some() {
                    s.sr &= !SPI_SR_BSY;
                    s.sck = false;
                    self.disarm(cd::SPI + i);
                    if !self.spi[i].receive_only() {
                        self.find(
                            Severity::Warning,
                            "spi-cut-off",
                            n as u32,
                            "RM0008 25.3.8 / RM0090 28.3.8: disabling the SPI",
                            |_| format!("SPI{n} was disabled in the middle of a word; wait for BSY = 0 first"),
                        );
                    }
                }
                let s = &self.spi[i];
                if s.on() && s.master() {
                    let low = if s.cr1 & SPI_CR1_SSM != 0 {
                        s.cr1 & SPI_CR1_SSI == 0
                    } else {
                        s.cr2 & SPI_CR2_SSOE == 0 && !self.gpio.in_level(Dev::Spi, n, NSS, true)
                    };
                    if low {
                        self.spi_mode_fault(i);
                        return true;
                    }
                } else if s.on() && old & SPI_CR1_SPE == 0 && self.spi_selected(s) {
                    self.spi_slave_front(i);
                }
                if (old ^ v) & (SPI_CR1_SPE | SPI_CR1_MSTR | SPI_CR1_CPOL | SPI_CR1_BIDIMODE | SPI_CR1_BIDIOE) != 0 {
                    self.spi_pads(i);
                }
                self.spi_start(i);
                self.spi_flags(i);
            }
            O_SPI_CR2 => {
                s.cr2 = v & 0xf7;
                self.spi_flags(i);
            }
            O_SPI_SR => {
                s.sr &= v | !SPI_SR_CRCERR;
                self.spi_flags(i);
            }
            O_SPI_DR => {
                if s.tdr.is_some() && s.master() && s.on() {
                    self.find(
                        Severity::Warning,
                        "spi-overwrite",
                        n as u32,
                        "RM0008 25.3.5 / RM0090 28.3.5: TXE",
                        |_| format!("SPI{n} data register written while TXE = 0; the waiting word is lost"),
                    );
                }
                let s = &mut self.spi[i];
                s.tdr = Some(v & 0xffff);
                s.sr &= !SPI_SR_TXE;
                if !s.master() && s.on() && s.count == 0 {
                    let s = &self.spi[i];
                    if self.spi_selected(s) {
                        self.spi_slave_front(i);
                        self.spi_miso(i);
                    }
                }
                self.spi_start(i);
                self.spi_flags(i);
            }
            O_SPI_CRCPR => s.crcpr = v & 0xffff,
            O_SPI_RXCRCR | O_SPI_TXCRCR => {}
            O_SPI_I2SCFGR => {
                s.i2scfgr = v & 0xfff;
                if v & SPI_I2SCFGR_I2SE != 0 {
                    self.find(
                        Severity::Warning,
                        "unmodelled-register",
                        n as u32,
                        "not modelled",
                        |_| format!("SPI{n} is used as I2S; this model moves no I2S data"),
                    );
                }
            }
            O_SPI_I2SPR => s.i2spr = v & 0x3ff,
            _ => return false,
        }
        true
    }
}
