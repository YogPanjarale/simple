//! Register plumbing. Reset values and writable bits come from the vendor
//! headers (see `scripts/esp-registers.py`), so a register nobody models still
//! reads back like the real one.

use std::collections::HashMap;
use std::ops::{Index, IndexMut};
use std::sync::OnceLock;

/// Bit field: shift and width.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Field(pub u8, pub u8);

impl Field {
    pub const fn mask(self) -> u32 {
        (((1u64 << self.1) - 1) as u32) << self.0
    }
    pub const fn get(self, v: u32) -> u32 {
        (v & self.mask()) >> self.0
    }
    pub const fn put(self, x: u32) -> u32 {
        (x << self.0) & self.mask()
    }
    pub const fn on(self, v: u32) -> bool {
        v & self.mask() != 0
    }
}

pub struct Info {
    pub off: u32,
    pub reset: u32,
    pub rw: u32,
    pub name: &'static str,
}

/// Every documented register of one chip, by block.
pub struct Table {
    pub blocks: HashMap<&'static str, (u32, Vec<Info>)>,
}

impl Table {
    fn parse(text: &'static str) -> Table {
        let mut blocks = HashMap::new();
        let mut cur: Option<(&'static str, (u32, Vec<Info>))> = None;
        let hex = |s: Option<&str>| u32::from_str_radix(s.unwrap(), 16).unwrap();
        for l in text.lines() {
            let mut w = l.split(' ');
            if let Some(b) = l.strip_prefix('@') {
                let name = b.split(' ').next().unwrap();
                w.next();
                if let Some((n, v)) = cur.replace((name, (hex(w.next()), vec![]))) {
                    blocks.insert(n, v);
                }
            } else {
                let (off, reset, rw) = (hex(w.next()), hex(w.next()), hex(w.next()));
                cur.as_mut().unwrap().1 .1.push(Info {
                    off,
                    reset,
                    rw,
                    name: w.next().unwrap(),
                });
            }
        }
        let (n, v) = cur.unwrap();
        blocks.insert(n, v);
        Table { blocks }
    }

    pub fn c3() -> &'static Table {
        static T: OnceLock<Table> = OnceLock::new();
        T.get_or_init(|| Table::parse(include_str!("regs/c3.txt")))
    }
    pub fn c6() -> &'static Table {
        static T: OnceLock<Table> = OnceLock::new();
        T.get_or_init(|| Table::parse(include_str!("regs/c6.txt")))
    }
    pub fn esp32() -> &'static Table {
        static T: OnceLock<Table> = OnceLock::new();
        T.get_or_init(|| Table::parse(include_str!("regs/esp32.txt")))
    }
    pub fn s3() -> &'static Table {
        static T: OnceLock<Table> = OnceLock::new();
        T.get_or_init(|| Table::parse(include_str!("regs/s3.txt")))
    }

    /// Name of the register at an absolute address.
    pub fn name(&self, addr: u32) -> Option<&'static str> {
        self.blocks
            .values()
            .filter(|(b, _)| addr >= *b && addr - b < 0x1000)
            .find_map(|(b, r)| r.iter().find(|i| i.off == addr - b).map(|i| i.name))
    }
}

/// Backing store of one block, indexed by byte offset.
#[derive(Clone)]
pub struct Regs {
    v: Vec<u32>,
    init: Vec<u32>,
    rw: Vec<u32>,
}

impl Regs {
    /// `block` names the header block; empty for one the headers lack.
    pub fn new(t: &Table, block: &str, bytes: u32) -> Regs {
        let n = (bytes / 4) as usize;
        let (mut init, mut rw) = (vec![0; n], vec![!0; n]);
        if let Some((_, regs)) = t.blocks.get(block) {
            for r in regs {
                if let Some(i) = init.get_mut(r.off as usize / 4) {
                    (*i, rw[r.off as usize / 4]) = (r.reset, r.rw);
                }
            }
        } else {
            assert!(block.is_empty(), "no register block {block}");
        }
        Regs {
            v: init.clone(),
            init,
            rw,
        }
    }
    /// Describe one more register.
    pub fn define(&mut self, off: u32, reset: u32, rw: u32) {
        let i = off as usize / 4;
        (self.v[i], self.init[i], self.rw[i]) = (reset, reset, rw);
    }
    pub fn reset(&mut self) {
        self.v.copy_from_slice(&self.init);
    }
    /// Guest write: only the bits documented as read/write change.
    #[inline]
    pub fn store(&mut self, off: u32, val: u32) -> u32 {
        let i = off as usize / 4;
        let old = self.v[i];
        self.v[i] = (old & !self.rw[i]) | (val & self.rw[i]);
        old
    }
    #[inline]
    pub fn on(&self, off: u32, f: Field) -> bool {
        f.on(self[off])
    }
    #[inline]
    pub fn set(&mut self, off: u32, f: Field, x: u32) {
        let v = &mut self[off];
        *v = (*v & !f.mask()) | f.put(x);
    }
    pub fn bytes(&self) -> u32 {
        self.v.len() as u32 * 4
    }
}

impl Index<u32> for Regs {
    type Output = u32;
    #[inline]
    fn index(&self, off: u32) -> &u32 {
        &self.v[off as usize / 4]
    }
}
impl IndexMut<u32> for Regs {
    #[inline]
    fn index_mut(&mut self, off: u32) -> &mut u32 {
        &mut self.v[off as usize / 4]
    }
}
