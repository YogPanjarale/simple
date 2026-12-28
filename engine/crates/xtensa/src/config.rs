//! What differs between the two chips.

/// Cycles of each kind of instruction, without the wait cycles of the bus. Waiting for the
/// result of an earlier instruction is averaged into the instruction that causes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub load: u8,
    pub store: u8,
    /// Added when a conditional branch is taken.
    pub taken: u8,
    pub jump: u8,
    pub call: u8,
    pub entry: u8,
    pub ret: u8,
    pub multiply: u8,
    pub multiply_high: u8,
    pub divide: u8,
    pub loop_setup: u8,
    /// Access to a special, user or external register.
    pub special: u8,
    pub sync: u8,
    pub atomic: u8,
    pub float: u8,
    pub exception: u8,
}

// These cycles are taken over from the older engine. They are not measured, and no document
// gives them. With them CoreMark on an ESP32-S3 at 160 MHz
// came to 386 there, where the data sheet (v2.2) says 443.

/// Seven pipeline stages, data memory that takes two cycles.
const LX6: Timing = Timing {
    load: 2,
    store: 1,
    taken: 3,
    jump: 3,
    call: 3,
    entry: 1,
    ret: 3,
    multiply: 2,
    multiply_high: 2,
    divide: 11,
    loop_setup: 2,
    special: 1,
    sync: 2,
    atomic: 4,
    float: 2,
    exception: 6,
};

/// Five pipeline stages.
const LX7: Timing = Timing {
    taken: 2,
    jump: 2,
    call: 2,
    ret: 2,
    multiply: 1,
    loop_setup: 1,
    float: 1,
    exception: 5,
    ..LX6
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub timing: Timing,
    /// The LX7 of the ESP32-S3: SALT, SALTU and the vector extension. Otherwise the LX6 of the
    /// ESP32 with its registers for double precision.
    pub lx7: bool,
}

impl Config {
    pub const ESP32: Config = Config {
        timing: LX6,
        lx7: false,
    };
    pub const ESP32S3: Config = Config { timing: LX7, lx7: true };
}
