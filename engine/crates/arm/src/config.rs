//! What differs between the cores: instruction set, optional units and cycle counts.

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Arch {
    /// Cortex-M0+
    V6M,
    /// Cortex-M3
    V7M,
    /// Cortex-M4: ARMv7-M with the DSP extension
    V7EM,
}

/// Cycles with memory that answers at once. Waits of the bus are added to them.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// What refilling the pipeline adds to B, BL, BX (also moves to PC) and POP or LDR of PC.
    pub branch: u32,
    pub link: u32,
    pub exchange: u32,
    pub load_pc: u32,
    pub mul: u32,
    pub mla: u32,
    pub long_mul: u32,
    pub long_mla: u32,
    /// MRS and MSR
    pub special: u32,
    /// DMB, DSB, ISB
    pub barrier: u32,
    /// WFI and WFE before the core sleeps
    pub sleep: u32,
    pub exception_entry: u32,
    pub exception_return: u32,
    pub tail_chain: u32,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub arch: Arch,
    pub fpu: bool,
    pub bit_band: bool,
    pub cpuid: u32,
    pub interrupts: usize,
    pub priority_bits: u32,
    /// 0 for a chip without a memory protection unit.
    pub mpu_regions: usize,
    /// First and last address of the single-cycle I/O port of a Cortex-M0+.
    pub io_port: Option<(u32, u32)>,
    /// Core cycles per tick of the external SysTick clock; 0 if the chip has none.
    pub systick_reference: u64,
    pub timing: Timing,
}

impl Config {
    /// Cortex-M0+ r0p1 with the single-cycle multiplier.
    ///
    /// Cycles: Cortex-M0+ TRM (DDI 0484C) table 3-1. The TRM gives 15 cycles from interrupt to
    /// handler. It gives none for the return: 10 is a load of the eight stacked words, 1+N, and
    /// one to start.
    pub fn cortex_m0plus() -> Config {
        Config {
            arch: Arch::V6M,
            fpu: false,
            bit_band: false,
            cpuid: 0x410C_C601,
            interrupts: 32,
            priority_bits: 2,
            mpu_regions: 8,
            io_port: None,
            systick_reference: 0,
            timing: Timing {
                branch: 1,
                link: 2,
                exchange: 1,
                load_pc: 2,
                mul: 1,
                mla: 1,
                long_mul: 1,
                long_mla: 1,
                special: 3,
                barrier: 3,
                sleep: 2,
                exception_entry: 15,
                exception_return: 10,
                tail_chain: 10,
            },
        }
    }

    /// Cortex-M3 r2p1.
    ///
    /// Cycles: Cortex-M3 TRM (100165) table 3-1. Where it gives a range (pipeline refill 1 to
    /// 3, UMULL 3 to 5, UMLAL 4 to 7) this is the middle of it.
    pub fn cortex_m3() -> Config {
        Config {
            arch: Arch::V7M,
            fpu: false,
            bit_band: true,
            cpuid: 0x412F_C231,
            interrupts: 60,
            priority_bits: 4,
            mpu_regions: 0,
            io_port: None,
            systick_reference: 8,
            timing: Timing {
                branch: 2,
                link: 2,
                exchange: 2,
                load_pc: 2,
                mul: 1,
                mla: 2,
                long_mul: 4,
                long_mla: 5,
                special: 2,
                barrier: 1,
                sleep: 1,
                exception_entry: 12,
                exception_return: 12,
                tail_chain: 6,
            },
        }
    }

    /// Cortex-M4 r0p1 with FPv4-SP. Cycles: Cortex-M4 TRM (100166) tables 3-1 and 7-1.
    pub fn cortex_m4f() -> Config {
        let m3 = Config::cortex_m3();
        Config {
            arch: Arch::V7EM,
            fpu: true,
            cpuid: 0x410F_C241,
            interrupts: 82,
            mpu_regions: 8,
            timing: Timing {
                mla: 1,
                long_mul: 1,
                long_mla: 1,
                ..m3.timing
            },
            ..m3
        }
    }
}
