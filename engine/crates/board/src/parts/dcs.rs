//! What the colour TFT controllers have in common: the commands of the MIPI display command set
//! that the ILI9341, ST7735 and ST7789 share, and their frame memory. Section numbers are those
//! of the ILI9341 datasheet.

use std::collections::VecDeque;

/// MADCTL bits (8.2.29).
pub(super) const MY: u8 = 0x80;
pub(super) const MX: u8 = 0x40;
pub(super) const MV: u8 = 0x20;
pub(super) const BGR: u8 = 0x08;

/// What a reset puts back, each to the value of its command's table in chapter 8.
pub(super) struct Registers {
    pub sleeping: bool,
    pub on: bool,
    pub inverted: bool,
    pub access: u8,
    /// Bits of a pixel on the wires: 12, 16 or 18.
    bits: u8,
    columns: (usize, usize),
    pages: (usize, usize),
    /// Column and page of the next pixel.
    at: (usize, usize),
    /// Top fixed area and scrolling area in lines, and the line that the area starts with.
    fixed: usize,
    scrolled: usize,
    start: usize,
    scrolling: bool,
}

pub(super) struct Dcs {
    /// Size of the frame memory, which can be larger than the glass.
    pub width: usize,
    pub height: usize,
    /// Red, green and blue of each pixel.
    pub memory: Vec<u8>,
    pub registers: Registers,
    /// The controller also takes 12 bit pixels.
    twelve: bool,
    command: u8,
    /// Parameters so far, or the bytes of the pixel that is coming in.
    arguments: Vec<u8>,
    /// What the next bytes of a read give.
    pub reply: VecDeque<u8>,
    pub version: u64,
}

/// Six bits of a colour over the whole range of a byte.
fn wide(six: u8) -> u8 {
    six << 2 | six >> 4
}

/// Four bits of a colour over the whole range of a byte.
fn four(part: u8) -> u8 {
    (part & 15) * 17
}

impl Dcs {
    pub fn new(width: usize, height: usize, twelve: bool) -> Self {
        Self {
            width,
            height,
            memory: vec![0; width * height * 3],
            registers: Self::fresh(width, height),
            twelve,
            command: 0,
            arguments: Vec::new(),
            reply: VecDeque::new(),
            version: 0,
        }
    }

    fn fresh(width: usize, height: usize) -> Registers {
        Registers {
            sleeping: true,
            on: false,
            inverted: false,
            access: 0,
            bits: 18,
            columns: (0, width - 1),
            pages: (0, height - 1),
            at: (0, 0),
            fixed: 0,
            scrolled: height,
            start: 0,
            scrolling: false,
        }
    }

    /// The reset pin or a loss of power: registers as new, the memory stays.
    pub fn blank(&mut self) {
        self.registers = Self::fresh(self.width, self.height);
        self.command = 0;
        self.arguments.clear();
        self.reply.clear();
        self.version += 1;
    }

    pub fn command(&mut self, command: u8) {
        self.command = command;
        self.arguments.clear();
        self.reply.clear();
        let registers = &mut self.registers;
        let shown = (
            registers.sleeping,
            registers.on,
            registers.inverted,
            registers.scrolling,
        );
        match command {
            0x01 => {
                // A software reset leaves the memory and the access control as they are.
                let access = registers.access;
                *registers = Registers {
                    access,
                    ..Self::fresh(self.width, self.height)
                };
                self.version += 1;
                return;
            }
            0x10 => registers.sleeping = true,
            0x11 => registers.sleeping = false,
            0x13 => registers.scrolling = false,
            0x20 => registers.inverted = false,
            0x21 => registers.inverted = true,
            0x28 => registers.on = false,
            0x29 => registers.on = true,
            0x2c => registers.at = (registers.columns.0, registers.pages.0),
            // Reads (8.2).
            0x0a => self.reply.push_back(
                0x08 | (registers.on as u8) << 2 | (!registers.sleeping as u8) << 4 | (registers.sleeping as u8) << 7,
            ),
            0x0b => self.reply.push_back(registers.access),
            0x0c => self.reply.push_back(match registers.bits {
                12 => 3,
                16 => 5,
                _ => 6,
            }),
            _ => {}
        }
        if shown
            != (
                registers.sleeping,
                registers.on,
                registers.inverted,
                registers.scrolling,
            )
        {
            self.version += 1;
        }
    }

    pub fn data(&mut self, byte: u8) {
        if matches!(self.command, 0x2c | 0x3c) {
            return self.colour(byte);
        }
        // Commands that are not listed here take their parameters and nothing changes.
        let wanted = match self.command {
            0x36 | 0x3a => 1,
            0x37 => 2,
            0x2a | 0x2b => 4,
            0x33 => 6,
            _ => return,
        };
        if self.arguments.len() == wanted {
            return;
        }
        self.arguments.push(byte);
        if self.arguments.len() < wanted {
            return;
        }
        let bytes = self.arguments.clone();
        let word = |index: usize| (bytes[index] as usize) << 8 | bytes[index + 1] as usize;
        let registers = &mut self.registers;
        match self.command {
            0x2a => registers.columns = (word(0), word(2)),
            0x2b => registers.pages = (word(0), word(2)),
            0x33 => (registers.fixed, registers.scrolled) = (word(0), word(2)),
            0x36 => {
                registers.access = bytes[0];
                self.version += 1;
            }
            0x37 => {
                (registers.start, registers.scrolling) = (word(0), true);
                self.version += 1;
            }
            _ => {
                registers.bits = match bytes[0] & 7 {
                    3 if self.twelve => 12,
                    5 => 16,
                    _ => 18,
                }
            }
        }
    }

    /// One byte of a pixel: two pixels in three bytes in 12 bit (ST7735 datasheet, 9.8.20), one
    /// in two bytes in 16 bit (7.6.6), in three in 18 bit (7.6.8).
    fn colour(&mut self, byte: u8) {
        self.arguments.push(byte);
        let rgb = match (self.registers.bits, &self.arguments[..]) {
            (12, &[first, second]) => {
                // The first of the pair is complete; the other half byte begins the second.
                self.store([four(first >> 4), four(first), four(second >> 4)]);
                return;
            }
            (12, &[_, second, third]) => [four(second), four(third >> 4), four(third)],
            (16, &[high, low]) => {
                let word = (high as u16) << 8 | low as u16;
                let five = |part: u16| (part as u8 & 31) << 1 | (part as u8 & 31) >> 4;
                [wide(five(word >> 11)), wide((word >> 5) as u8 & 63), wide(five(word))]
            }
            (18, &[red, green, blue]) => [wide(red >> 2), wide(green >> 2), wide(blue >> 2)],
            _ => return,
        };
        self.arguments.clear();
        self.store(rgb);
    }

    /// Puts a pixel where the address counter stands and moves the counter on.
    fn store(&mut self, rgb: [u8; 3]) {
        let registers = &self.registers;
        let (column, page) = registers.at;
        // Exchange first, then mirror the columns and rows of the memory (7.1, address mapping).
        let (x, y) = if registers.access & MV != 0 {
            (page, column)
        } else {
            (column, page)
        };
        if x < self.width && y < self.height {
            let x = if registers.access & MX != 0 {
                self.width - 1 - x
            } else {
                x
            };
            let y = if registers.access & MY != 0 {
                self.height - 1 - y
            } else {
                y
            };
            let at = (y * self.width + x) * 3;
            if self.memory[at..at + 3] != rgb {
                self.memory[at..at + 3].copy_from_slice(&rgb);
                self.version += 1;
            }
        }
        let registers = &mut self.registers;
        registers.at = if column < registers.columns.1 {
            (column + 1, page)
        } else if page < registers.pages.1 {
            (registers.columns.0, page + 1)
        } else {
            (registers.columns.0, registers.pages.0)
        };
    }

    /// The line of the memory that a line of the glass shows (8.2.25, 8.2.30).
    pub fn line(&self, line: usize) -> usize {
        let registers = &self.registers;
        let (fixed, scrolled) = (registers.fixed, registers.scrolled);
        if !registers.scrolling || scrolled == 0 || line < fixed || line >= fixed + scrolled {
            return line;
        }
        let ahead = registers.start as isize - fixed as isize;
        (fixed + (line as isize - fixed as isize + ahead).rem_euclid(scrolled as isize) as usize) % self.height
    }
}
