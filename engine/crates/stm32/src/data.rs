//! The generated fact tables (`data/*.txt`, see scripts/stm32-regs.py), parsed
//! once per part.

use crate::base::Pin;
use std::collections::HashMap;

/// What a pin function connects to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Dev {
    Tim,
    Usart,
    Spi,
    I2s,
    I2c,
    Can,
    Mco,
    Usb,
    Other,
}

/// Signal of a peripheral as named in the datasheet's pin table. Timer channel
/// n is `n`, its complementary output `CHN + n`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Sig {
    pub dev: Dev,
    /// Instance number as printed: 1 for USART1.
    pub n: u8,
    pub f: u8,
}

pub const CHN: u8 = 8;
pub const ETR: u8 = 5;
pub const BKIN: u8 = 6;
pub const TX: u8 = 0;
pub const RX: u8 = 1;
pub const CTS: u8 = 2;
pub const RTS: u8 = 3;
pub const SCK: u8 = 0;
pub const MISO: u8 = 1;
pub const MOSI: u8 = 2;
pub const NSS: u8 = 3;
#[cfg(test)]
const SD: u8 = 2;
pub const SCL: u8 = 0;
pub const SDA: u8 = 1;
pub const DM: u8 = 0;
pub const DP: u8 = 1;

impl Sig {
    pub fn new(dev: Dev, n: u8, f: u8) -> Sig {
        Sig { dev, n, f }
    }
    fn parse(s: &str) -> Sig {
        let other = Sig::new(Dev::Other, 0, 0);
        let Some((d, f)) = s.split_once('_') else { return other };
        let n: u8 = d
            .rsplit(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|x| x.parse().ok())
            .unwrap_or(0);
        let pick = |names: &[&str]| names.iter().position(|x| *x == f).map(|i| i as u8);
        let (dev, f) = if d.starts_with("TIM") {
            let f = match f {
                "ETR" => Some(ETR),
                "BKIN" => Some(BKIN),
                _ => f.strip_prefix("CH").and_then(|c| match c.strip_suffix('N') {
                    Some(c) => c.parse::<u8>().ok().map(|c| c + CHN),
                    None => c.parse().ok(),
                }),
            };
            (Dev::Tim, f)
        } else if d.starts_with("USART") || d.starts_with("UART") {
            (Dev::Usart, pick(&["TX", "RX", "CTS", "RTS", "CK"]))
        } else if d.starts_with("SPI") {
            (Dev::Spi, pick(&["SCK", "MISO", "MOSI", "NSS"]))
        } else if d.starts_with("I2S") {
            (Dev::I2s, pick(&["CK", "WS", "SD", "MCK"]))
        } else if d.starts_with("I2C") {
            (Dev::I2c, pick(&["SCL", "SDA", "SMBA"]))
        } else if d.starts_with("CAN") {
            return pick(&["TX", "RX"]).map_or(other, |f| Sig::new(Dev::Can, n.max(1), f));
        } else if d == "USB" && !f.contains("HS") {
            (
                Dev::Usb,
                if f.ends_with("DM") {
                    Some(DM)
                } else if f.ends_with("DP") {
                    Some(DP)
                } else {
                    None
                },
            )
        } else if d == "RCC" && f.starts_with("MCO") {
            return Sig::new(Dev::Mco, if f.ends_with('2') { 2 } else { 1 }, 0);
        } else {
            return other;
        };
        f.map_or(other, |f| Sig::new(dev, n, f))
    }
}

/// One entry of the alternate-function table.
#[derive(Clone, Copy, Debug)]
pub struct Af {
    pub pin: Pin,
    pub sig: Sig,
    /// F1: field of AFIO_MAPR that routes this signal. F4: unused.
    pub mask: u32,
    /// F1: value of that field. F4: alternate function number.
    pub val: u32,
    /// F1: the field is in MAPR2 instead.
    pub second: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Reg {
    pub block: &'static str,
    pub name: &'static str,
    pub reset: u32,
    pub rw: u32,
    /// Bits the manual documents.
    pub known: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct DmaReq {
    pub ctl: u8,
    pub stream: u8,
    pub sel: u8,
    pub req: u8,
}

#[derive(Default)]
pub struct Data {
    pub regs: HashMap<u32, Reg>,
    pub blocks: Vec<(&'static str, u32)>,
    pub irqs: Vec<(usize, &'static str)>,
    pub afs: Vec<Af>,
    /// (pin, ADC number, channel).
    pub adc: Vec<(Pin, u8, u8)>,
    pub reqs: Vec<&'static str>,
    pub dma: Vec<DmaReq>,
}

/// "PA9" -> 9, "PB0" -> 16.
pub fn pin(name: &str) -> Option<Pin> {
    let b = name.as_bytes();
    if b.len() < 3 || b[0] != b'P' || !(b'A'..=b'K').contains(&b[1]) {
        return None;
    }
    let digits: String = name[2..].chars().take_while(|c| c.is_ascii_digit()).collect();
    let n: u8 = digits.parse().ok()?;
    (n < 16).then_some((b[1] - b'A') * 16 + n)
}

impl Data {
    pub fn parse(text: &'static str, maps: &[&str]) -> Data {
        let mut d = Data::default();
        let (mut base, mut block) = (0, "");
        let hex = |s: &str| u32::from_str_radix(s, 16).expect("generated table");
        for l in text.lines() {
            let f: Vec<&'static str> = l.split(' ').collect();
            match f[0] {
                "block" => {
                    (block, base) = (f[1], hex(f[2]));
                    d.blocks.push((block, base));
                }
                "reg" => {
                    d.regs.insert(
                        base + hex(f[1]),
                        Reg {
                            block,
                            name: f[5],
                            reset: hex(f[2]),
                            rw: hex(f[3]),
                            known: hex(f[4]),
                        },
                    );
                }
                "irq" => d.irqs.push((f[1].parse().unwrap(), f[2])),
                "af" => {
                    let (mask, val) = if f.len() >= 5 {
                        (hex(f[3]), hex(f[4]))
                    } else {
                        (0, f[3].parse().unwrap())
                    };
                    d.afs.push(Af {
                        pin: pin(f[1]).unwrap(),
                        sig: Sig::parse(f[2]),
                        mask,
                        val,
                        second: f.len() == 6,
                    });
                }
                "ana" => {
                    if let Some((a, c)) = f[2].strip_prefix("ADC").and_then(|x| x.split_once("_IN")) {
                        d.adc.push((pin(f[1]).unwrap(), a.parse().unwrap(), c.parse().unwrap()));
                    }
                }
                _ => {}
            }
        }
        for l in include_str!("data/dma.txt").lines() {
            let f: Vec<&'static str> = l.split(' ').collect();
            if !maps.contains(&f[0]) {
                continue;
            }
            let (ctl, second) = (f[1].parse().unwrap(), f[2].parse().unwrap());
            for (stream, names) in f[3..].iter().enumerate().filter(|cell| *cell.1 != "-") {
                let (stream, sel) = if f[0] == "f1" {
                    (second, 0)
                } else {
                    (stream as u8, second)
                };
                for name in names.split(',') {
                    d.request(name, ctl, stream, sel);
                }
            }
        }
        assert!(d.reqs.len() <= 128);
        d
    }

    fn request(&mut self, name: &'static str, ctl: u8, stream: u8, sel: u8) {
        let known = self.reqs.iter().position(|r| *r == name);
        let req = known.unwrap_or(self.reqs.len()) as u8;
        if known.is_none() {
            self.reqs.push(name);
        }
        self.dma.push(DmaReq { ctl, stream, sel, req });
    }

    /// Bit of a DMA request line in the request set, 0 if this part lacks it.
    pub fn req(&self, name: &str) -> u128 {
        self.reqs.iter().position(|r| *r == name).map_or(0, |i| 1 << i)
    }
    pub fn base(&self, block: &str) -> Option<u32> {
        self.blocks.iter().find(|b| b.0 == block).map(|b| b.1)
    }
    /// Interrupt number of the first vector that serves one of `names`.
    pub fn irq(&self, name: &str) -> Option<usize> {
        self.irqs.iter().find(|i| i.1 == name).map(|i| i.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_names() {
        assert_eq!(Sig::parse("TIM1_CH2N"), Sig::new(Dev::Tim, 1, CHN + 2));
        assert_eq!(Sig::parse("TIM12_CH1"), Sig::new(Dev::Tim, 12, 1));
        assert_eq!(Sig::parse("I2S3_SD"), Sig::new(Dev::I2s, 3, SD));
        assert_eq!(Sig::parse("I2C1_SDA"), Sig::new(Dev::I2c, 1, SDA));
        assert_eq!(Sig::parse("UART4_RX"), Sig::new(Dev::Usart, 4, RX));
        assert_eq!(Sig::parse("CAN_TX"), Sig::new(Dev::Can, 1, TX));
        assert_eq!(Sig::parse("USB_OTG_FS_DP"), Sig::new(Dev::Usb, 0, DP));
        assert_eq!(Sig::parse("SYS_JTDI").dev, Dev::Other);
        assert_eq!(pin("PB12"), Some(28));
        assert_eq!(pin("PDR_ON"), None);
    }
}
