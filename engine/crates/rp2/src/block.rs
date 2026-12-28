//! Peripheral registers as the vendor describes them, and storage for their values.

/// Which bits of a register exist, and what they do.
#[derive(Debug)]
pub struct Register {
    pub offset: u32,
    pub name: &'static str,
    pub reset: u32,
    pub read: u32,
    pub write: u32,
    /// Bits that writing a one clears.
    pub clear: u32,
}

/// One peripheral.
#[derive(Debug)]
pub struct Block {
    pub name: &'static str,
    pub base: u32,
    /// Its bit in RESETS.
    pub reset: Option<u32>,
    pub registers: &'static [Register],
}

/// Turns a table into a module with one constant for each offset, and the table itself.
macro_rules! block {
    ($block:ident $($offset:literal $name:ident $reset:literal $read:literal $write:literal $clear:literal;)*) => {
        pub mod $block {
            $(pub const $name: u32 = $offset;)*
            pub static REGISTERS: &[super::Register] = &[$(super::Register {
                offset: $offset,
                name: stringify!($name),
                reset: $reset,
                read: $read,
                write: $write,
                clear: $clear,
            }),*];
        }
    };
}
pub(crate) use block;

/// Bytes of registers in a block. The rest of its 16 KiB are the same registers again, for
/// writes that flip, set or clear single bits.
pub const SPAN: u32 = 0x1000;

/// What a write means at each of the four copies: as it is, flip, set or clear bits.
pub fn combine(kind: u32, old: u32, value: u32) -> u32 {
    match kind {
        0 => value,
        1 => old ^ value,
        2 => old | value,
        _ => old & !value,
    }
}

/// The current values of a block's registers.
pub struct Values {
    pub block: &'static Block,
    values: Vec<u32>,
    /// Places in `block.registers`, by word.
    places: Vec<Option<u16>>,
}

impl Values {
    pub fn new(block: &'static Block) -> Values {
        let words = (SPAN / 4) as usize;
        let mut places = vec![None; words];
        for (place, register) in block.registers.iter().enumerate() {
            places[register.offset as usize / 4] = Some(place as u16);
        }
        let mut values = Values {
            block,
            values: vec![0; words],
            places,
        };
        values.reset();
        values
    }

    pub fn reset(&mut self) {
        for register in self.block.registers {
            self.set(register.offset, register.reset);
        }
    }

    pub fn register(&self, offset: u32) -> Option<&'static Register> {
        self.places[offset as usize / 4].map(|place| &self.block.registers[place as usize])
    }

    pub fn get(&self, offset: u32) -> u32 {
        self.values[offset as usize / 4]
    }

    pub fn set(&mut self, offset: u32, value: u32) {
        self.values[offset as usize / 4] = value;
    }

    /// A write by software: only bits that can be written change.
    pub fn store(&mut self, register: &Register, value: u32) {
        let old = self.get(register.offset) & !(value & register.clear);
        self.set(register.offset, old & !register.write | value & register.write);
    }
}
