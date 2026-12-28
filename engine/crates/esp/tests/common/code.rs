//! Instructions of the processor, for programs of a few words.

pub const RAM: u32 = 0x4038_0000;

pub fn lui(rd: u32, value: u32) -> u32 {
    value & 0xffff_f000 | rd << 7 | 0x37
}
pub fn addi(rd: u32, rs: u32, value: i32) -> u32 {
    (value as u32) << 20 | rs << 15 | rd << 7 | 0x13
}
pub fn lw(rd: u32, rs: u32, offset: u32) -> u32 {
    offset << 20 | rs << 15 | 2 << 12 | rd << 7 | 0x03
}
pub fn sw(rs2: u32, rs1: u32, offset: u32) -> u32 {
    (offset >> 5) << 25 | rs2 << 20 | rs1 << 15 | 2 << 12 | (offset & 31) << 7 | 0x23
}
pub fn csrw(number: u32, rs: u32) -> u32 {
    number << 20 | rs << 15 | 1 << 12 | 0x73
}
pub const WFI: u32 = 0x1050_0073;
pub const STOP: u32 = 0x0000_006f;

pub fn csrr(rd: u32, number: u32) -> u32 {
    number << 20 | 2 << 12 | rd << 7 | 0x73
}
