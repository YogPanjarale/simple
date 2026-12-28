//! The official riscv-tests, one test for each file, and CoreMark.

mod common;

use common::{load, Ram};
use riscv::{Cpu, Extensions, NoChipCsrs};
use silicon::core::{Bus, Processor, Stop};
use silicon::mem::Fault;

/// Runs a riscv-test until it writes to `tohost`: 1 is a pass, otherwise the number of the
/// failed case times two plus one.
fn riscv_test(name: &str) {
    let mut ram = Ram::new(0x8000_0000, 0x1_0000);
    let image = load(name, &mut ram);
    let tohost = image.symbol("tohost").expect("no tohost").address;
    let mut cpu = Cpu::new(image.entry.unwrap(), Extensions::ALL, NoChipCsrs);
    for _ in 0..100_000 {
        cpu.step(&mut ram);
        match ram.word(tohost) {
            0 => {}
            1 => return,
            code => panic!("{name}: case {} failed", code >> 1),
        }
    }
    panic!("{name}: no result, pc {:08x}, mcause {:x}", cpu.pc, cpu.mcause);
}

macro_rules! official {
    ($($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                riscv_test(&stringify!($name).replacen('_', "-", 1));
            }
        )*

        #[test]
        fn every_official_file_is_run() {
            let mut listed: Vec<String> =
                [$(stringify!($name)),*].map(|name| name.replacen('_', "-", 1)).to_vec();
            let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
            let mut present: Vec<String> = std::fs::read_dir(folder)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.starts_with("rv32"))
                .collect();
            listed.sort();
            present.sort();
            assert_eq!(listed, present);
            assert_eq!(listed.len(), 96);
        }
    };
}

official! {
    rv32ua_amoadd_w, rv32ua_amoand_w, rv32ua_amomax_w, rv32ua_amomaxu_w, rv32ua_amomin_w,
    rv32ua_amominu_w, rv32ua_amoor_w, rv32ua_amoswap_w, rv32ua_amoxor_w, rv32ua_lrsc, rv32uc_rvc,
    rv32ui_add, rv32ui_addi, rv32ui_and, rv32ui_andi, rv32ui_auipc, rv32ui_beq, rv32ui_bge,
    rv32ui_bgeu, rv32ui_blt, rv32ui_bltu, rv32ui_bne, rv32ui_fence, rv32ui_fence_i, rv32ui_jal,
    rv32ui_jalr, rv32ui_lb, rv32ui_lbu, rv32ui_ld_st, rv32ui_lh, rv32ui_lhu, rv32ui_lui,
    rv32ui_lw, rv32ui_ma_data, rv32ui_or, rv32ui_ori, rv32ui_sb, rv32ui_sh, rv32ui_simple,
    rv32ui_sll, rv32ui_slli, rv32ui_slt, rv32ui_slti, rv32ui_sltiu, rv32ui_sltu, rv32ui_sra,
    rv32ui_srai, rv32ui_srl, rv32ui_srli, rv32ui_st_ld, rv32ui_sub, rv32ui_sw, rv32ui_xor,
    rv32ui_xori, rv32um_div, rv32um_divu, rv32um_mul, rv32um_mulh, rv32um_mulhsu, rv32um_mulhu,
    rv32um_rem, rv32um_remu, rv32uzba_sh1add, rv32uzba_sh2add, rv32uzba_sh3add, rv32uzbb_andn,
    rv32uzbb_clz, rv32uzbb_cpop, rv32uzbb_ctz, rv32uzbb_max, rv32uzbb_maxu, rv32uzbb_min,
    rv32uzbb_minu, rv32uzbb_orc_b, rv32uzbb_orn, rv32uzbb_rev8, rv32uzbb_rol, rv32uzbb_ror,
    rv32uzbb_rori, rv32uzbb_sext_b, rv32uzbb_sext_h, rv32uzbb_xnor, rv32uzbb_zext_h,
    rv32uzbkb_brev8, rv32uzbkb_pack, rv32uzbkb_packh, rv32uzbkb_unzip, rv32uzbkb_zip,
    rv32uzbs_bclr, rv32uzbs_bclri, rv32uzbs_bext, rv32uzbs_bexti, rv32uzbs_binv, rv32uzbs_binvi,
    rv32uzbs_bset, rv32uzbs_bseti,
}

/// What the start code and output routine of the two CoreMark files expect: a character output
/// at 0x1000_0000, the end of the program at +4 and a microsecond clock at +8.
struct Board {
    ram: Ram,
    text: String,
    ended: bool,
    micros: u32,
}

impl Bus for Board {
    fn read(&mut self, addr: u32, size: u32) -> Result<(u32, u32), Fault> {
        match addr {
            0x1000_0008 => Ok((self.micros, 0)),
            _ => self.ram.read(addr, size),
        }
    }

    fn write(&mut self, addr: u32, size: u32, value: u32) -> Result<u32, Fault> {
        match addr {
            0x1000_0000 => self.text.push(value as u8 as char),
            0x1000_0004 => self.ended = true,
            _ => return self.ram.write(addr, size, value),
        }
        Ok(0)
    }

    fn fetch(&mut self, addr: u32) -> Result<(u16, u32), Fault> {
        self.ram.fetch(addr)
    }
}

/// Runs CoreMark at 10 MHz, slow enough for the ten seconds that a valid run must take.
fn coremark(name: &str, extensions: Extensions) {
    const CYCLES_PER_MICRO: u64 = 10;
    let mut ram = Ram::new(0, 0x1_0000);
    ram.blocks.push((0x2000_0000, vec![0; 0x4_0000]));
    let image = load(name, &mut ram);
    let mut board = Board {
        ram,
        text: String::new(),
        ended: false,
        micros: 0,
    };
    let mut cpu = Cpu::new(image.entry.unwrap(), extensions, NoChipCsrs);
    let start = std::time::Instant::now();
    while !board.ended {
        let stop = cpu.run(&mut board, cpu.cycles + 1000);
        assert_eq!(stop, Stop::Ran, "after {}", board.text);
        board.micros = (cpu.cycles / CYCLES_PER_MICRO) as u32;
        assert!(cpu.cycles < 1_000_000_000, "does not end: {}", board.text);
    }
    let speed = cpu.minstret as f64 / start.elapsed().as_secs_f64() / 1e6;
    println!(
        "{}\n{name}: {} instructions, {speed:.0} million per second",
        board.text, cpu.minstret
    );

    // core_main.c of CoreMark holds these values for the 2K performance run.
    for line in [
        "seedcrc          : 0xe9f5",
        "[0]crclist       : 0xe714",
        "[0]crcmatrix     : 0x1fd7",
        "[0]crcstate      : 0x8e3a",
        "Correct operation validated.",
    ] {
        assert!(board.text.contains(line), "{line} is missing in:\n{}", board.text);
    }
    assert!(!board.text.contains("ERROR"), "{}", board.text);
}

#[test]
fn coremark_rv32imc() {
    coremark("coremark-rv32imc.elf", Extensions::default());
}

#[test]
fn coremark_rv32imacb() {
    let extensions = Extensions {
        zbkb: false,
        zcb: false,
        zcmp: false,
        ..Extensions::ALL
    };
    coremark("coremark-rv32imacb.elf", extensions);
}
