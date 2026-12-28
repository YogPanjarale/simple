//! The windowed registers, section "Windowed Register Option". They come in 16 groups of four;
//! the window shows four groups, and a call moves it up by one to three.

use crate::cause;
use crate::cpu::{Cpu, Trap, PS_CALLINC_SHIFT, PS_EXCM, PS_OWB_SHIFT, PS_WOE};

/// The vectors for a frame of 4, 8 or 12 registers: overflow, and underflow 0x40 after it.
const FRAME_VECTOR: [u32; 3] = [0x000, 0x080, 0x100];
const UNDERFLOW: u32 = 0x040;

/// The upper two bits of a return address hold the size of the call; the caller lies in the same
/// gigabyte as the function that returns.
const RETURN_ADDRESS: u32 = 0x3fff_ffff;

impl Cpu {
    #[inline(always)]
    fn index(&self, register: u8) -> usize {
        (self.window_base as usize * 4 + register as usize) & 63
    }

    /// A register of the current window, a0 to a15.
    #[inline(always)]
    pub fn a(&self, register: u8) -> u32 {
        self.registers[self.index(register)]
    }

    #[inline(always)]
    pub fn set_a(&mut self, register: u8, value: u32) {
        self.registers[self.index(register)] = value;
    }

    /// WindowStart as seen from the window: bit 0 is the current one, bit 15 the group below.
    #[inline(always)]
    fn frames(&self) -> u32 {
        self.window_start.rotate_right(self.window_base as u32) as u32
    }

    fn windows_checked(&self) -> bool {
        self.ps & (PS_WOE | PS_EXCM) == PS_WOE
    }

    /// How many groups above the first can be used before one belongs to a caller.
    #[inline(always)]
    pub(crate) fn free_groups(&self) -> u8 {
        if !self.windows_checked() {
            return 3;
        }
        (self.frames() >> 1 | 1 << 3).trailing_zeros() as u8
    }

    pub(crate) fn move_window(&mut self, by: i32) {
        self.window_base = (self.window_base as i32 + by) as u8 & 15;
    }

    fn window_exception(&mut self, by: i32, vector: u32) {
        self.special.epc[1] = self.pc;
        self.ps = self.ps & !(15 << PS_OWB_SHIFT) | (self.window_base as u32) << PS_OWB_SHIFT | PS_EXCM;
        self.move_window(by);
        self.enter(vector);
    }

    /// Section "Window Overflow Check": the handler runs in the window that it has to save.
    pub(crate) fn window_overflow(&mut self) {
        // Doubled, because the search goes past the last group.
        let frames = self.frames() | self.frames() << 16;
        let nearest = (frames >> 1).trailing_zeros() + 1;
        // The size of that frame is the distance to the one above it.
        let size = (frames >> nearest >> 1 | 1 << 2).trailing_zeros();
        self.window_exception(nearest as i32, FRAME_VECTOR[size as usize]);
    }

    pub(crate) fn window_underflow(&mut self, by: u32) {
        self.window_exception(-(by as i32), FRAME_VECTOR[by as usize - 1] + UNDERFLOW);
    }

    /// The part of CALLn and CALLXn that depends on n.
    pub(crate) fn link(&mut self, window: u8, next: u32) {
        let mut address = next;
        if window != 0 {
            self.ps = self.ps & !(3 << PS_CALLINC_SHIFT) | (window as u32) << PS_CALLINC_SHIFT;
            address = next & RETURN_ADDRESS | (window as u32) << 30;
        }
        self.set_a(4 * window, address);
    }

    pub(crate) fn entry(&mut self, s: u8, frame: u32, word: u32) -> Result<(), Trap> {
        let window = (self.ps >> PS_CALLINC_SHIFT & 3) as u8;
        if s > 3 || !self.windows_checked() {
            return Err(self.illegal(word));
        }
        if window > self.free_groups() {
            return Err(Trap::WindowOverflow);
        }
        self.set_a(4 * window + s, self.a(s).wrapping_sub(frame));
        self.move_window(window as i32);
        self.window_start |= 1 << self.window_base;
        Ok(())
    }

    /// RETW; returns the address to go to.
    pub(crate) fn windowed_return(&mut self, word: u32) -> Result<u32, Trap> {
        let address = self.a(0);
        let window = address >> 30;
        // The nearest frame below within three groups, 0 if there is none.
        let frames = self.frames();
        let caller = (1..=3).find(|by| frames >> (16 - by) & 1 != 0).unwrap_or(0);
        if window == 0 || caller != 0 && caller != window || !self.windows_checked() {
            return Err(self.illegal(word));
        }
        if caller == 0 {
            return Err(Trap::WindowUnderflow { by: window });
        }
        self.window_start &= !(1 << self.window_base);
        self.move_window(-(window as i32));
        Ok(self.pc & !RETURN_ADDRESS | address & RETURN_ADDRESS)
    }

    /// RFWO and RFWU: the frame is saved, or here again.
    pub(crate) fn return_from_window(&mut self, restored: bool) {
        let bit = 1 << self.window_base;
        if restored {
            self.window_start |= bit;
        } else {
            self.window_start &= !bit;
        }
        self.window_base = (self.ps >> PS_OWB_SHIFT & 15) as u8;
        self.ps &= !PS_EXCM;
    }

    /// MOVSP: the save area below the stack pointer has to move along if the caller is there.
    pub(crate) fn move_stack_pointer(&mut self, d: u8, s: u8) -> Result<(), Trap> {
        if self.frames() & 0xe000 == 0 && self.windows_checked() {
            return Err(Trap::plain(cause::ALLOCA));
        }
        self.set_a(d, self.a(s));
        Ok(())
    }
}
