use silicon::elf::{elf, load, raw, uf2};
use silicon::mem::{BankKind, Mem};

fn put16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

#[allow(clippy::too_many_arguments)] // the fields of a section header
fn section(bytes: &mut [u8], at: usize, name: u32, kind: u32, offset: u32, size: u32, link: u32, entry_size: u32) {
    put32(bytes, at, name);
    put32(bytes, at + 4, kind);
    put32(bytes, at + 16, offset);
    put32(bytes, at + 20, size);
    put32(bytes, at + 24, link);
    put32(bytes, at + 36, entry_size);
}

fn line_program_v4(address: u32) -> Vec<u8> {
    let mut program = vec![0, 5, 2];
    program.extend_from_slice(&address.to_le_bytes());
    program.extend_from_slice(&[3, 41, 1, 2, 2, 0, 1, 1]);
    let mut header = vec![1, 1, 1, 0, 1, 13];
    header.extend_from_slice(&[0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);
    header.push(0);
    header.extend_from_slice(b"main.c\0");
    header.extend_from_slice(&[0, 0, 0, 0]);
    line_unit(4, &header, &program)
}

fn line_program_v5(address: u32) -> Vec<u8> {
    let mut program = vec![0, 5, 2];
    program.extend_from_slice(&address.to_le_bytes());
    program.extend_from_slice(&[3, 41, 1, 2, 2, 4, 0, 1, 2, 2, 0, 1, 1]);
    let mut header = vec![1, 1, 1, 0, 1, 13];
    header.extend_from_slice(&[0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);
    header.extend_from_slice(&[1, 1, 8, 0x80, 0x01]);
    for index in 0..128 {
        header.extend_from_slice(format!("d{index}\0").as_bytes());
    }
    header.extend_from_slice(&[3, 1, 8, 2, 0x0b, 5, 0x1e, 2]);
    header.extend_from_slice(b"first.c\0");
    header.push(0);
    header.extend_from_slice(&[0; 16]);
    header.extend_from_slice(b"main.c\0");
    header.push(1);
    header.extend_from_slice(&[1; 16]);
    line_unit(5, &header, &program)
}

fn line_unit(version: u16, header: &[u8], program: &[u8]) -> Vec<u8> {
    let mut unit = vec![0; 6];
    unit[4..6].copy_from_slice(&version.to_le_bytes());
    if version >= 5 {
        unit.extend_from_slice(&[4, 0]);
    }
    unit.extend_from_slice(&(header.len() as u32).to_le_bytes());
    unit.extend_from_slice(header);
    unit.extend_from_slice(program);
    let length = (unit.len() - 4) as u32;
    unit[..4].copy_from_slice(&length.to_le_bytes());
    unit
}

fn elf32_image(debug_line: &[u8]) -> Vec<u8> {
    let section_offset = (0x1e0 + debug_line.len() + 15) & !15;
    let mut bytes = vec![0; section_offset + 5 * 40];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 1;
    bytes[5] = 1;
    bytes[6] = 1;
    put16(&mut bytes, 16, 2);
    put16(&mut bytes, 18, 40);
    put32(&mut bytes, 20, 1);
    put32(&mut bytes, 24, 0x2000_0000);
    put32(&mut bytes, 28, 52);
    put32(&mut bytes, 32, section_offset as u32);
    put16(&mut bytes, 40, 52);
    put16(&mut bytes, 42, 32);
    put16(&mut bytes, 44, 1);
    put16(&mut bytes, 46, 40);
    put16(&mut bytes, 48, 5);
    put16(&mut bytes, 50, 1);

    put32(&mut bytes, 52, 1);
    put32(&mut bytes, 56, 0x100);
    put32(&mut bytes, 60, 0x2000_0000);
    put32(&mut bytes, 64, 0x1000_1000);
    put32(&mut bytes, 68, 4);
    put32(&mut bytes, 72, 8);
    put32(&mut bytes, 76, 5);
    put32(&mut bytes, 80, 4);
    bytes[0x100..0x104].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);

    let names = b"\0.shstrtab\0.strtab\0.symtab\0.debug_line\0";
    bytes[0x180..0x180 + names.len()].copy_from_slice(names);
    bytes[0x1b0..0x1b6].copy_from_slice(b"\0main\0");
    put32(&mut bytes, 0x1d0, 1);
    put32(&mut bytes, 0x1d4, 0x2000_0001);
    put32(&mut bytes, 0x1d8, 4);
    bytes[0x1dc] = 0x12;
    put16(&mut bytes, 0x1de, 1);
    bytes[0x1e0..0x1e0 + debug_line.len()].copy_from_slice(debug_line);

    section(&mut bytes, section_offset + 40, 1, 3, 0x180, names.len() as u32, 0, 0);
    section(&mut bytes, section_offset + 80, 11, 3, 0x1b0, 6, 0, 0);
    section(&mut bytes, section_offset + 120, 19, 2, 0x1c0, 32, 2, 16);
    section(
        &mut bytes,
        section_offset + 160,
        27,
        1,
        0x1e0,
        debug_line.len() as u32,
        0,
        0,
    );
    bytes
}

fn uf2_block(address: u32, payload: &[u8]) -> Vec<u8> {
    uf2_family_block(None, 0, 1, address, payload)
}

fn uf2_family_block(family: Option<u32>, number: u32, count: u32, address: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 512];
    put32(&mut bytes, 0, 0x0a32_4655);
    put32(&mut bytes, 4, 0x9e5d_5157);
    if family.is_some() {
        put32(&mut bytes, 8, 0x2000);
    }
    put32(&mut bytes, 12, address);
    put32(&mut bytes, 16, payload.len() as u32);
    put32(&mut bytes, 20, number);
    put32(&mut bytes, 24, count);
    put32(&mut bytes, 28, family.unwrap_or(0));
    bytes[32..32 + payload.len()].copy_from_slice(payload);
    put32(&mut bytes, 508, 0x0ab1_6f30);
    bytes
}

#[test]
fn raw_and_uf2_images_load_at_guest_addresses() {
    let raw_image = raw(&[1, 2, 3, 4], 0x1000_0200);
    assert_eq!(raw_image.entry, Some(0x1000_0200));
    assert_eq!(raw_image.segments[0].load, 0x1000_0200);
    assert_eq!(raw_image.segments[0].run, 0x1000_0200);
    assert_eq!(raw_image.segments[0].family, None);

    let uf2_image = uf2(&uf2_block(0x1000_1000, &[0xde, 0xad, 0xbe, 0xef])).unwrap();
    assert_eq!(uf2_image.entry, None);
    assert!(uf2_image.families.is_empty());
    let mut mem = Mem::new();
    mem.bank(BankKind::Flash, 0x1000_0000, 0x2000).unwrap();
    load(&mut mem, &uf2_image).unwrap();
    assert_eq!(mem.read(0x1000_1000, 4).unwrap(), 0xefbe_adde);
}

#[test]
fn uf2_families_have_independent_block_counts() {
    let mut bytes = uf2_family_block(Some(0x1111), 0, 2, 0x1000_0000, &[1]);
    bytes.extend_from_slice(&uf2_family_block(Some(0x2222), 0, 1, 0x1000_0100, &[3]));
    bytes.extend_from_slice(&uf2_family_block(Some(0x1111), 1, 2, 0x1000_0001, &[2]));
    let image = uf2(&bytes).unwrap();
    assert_eq!(image.families, [0x1111, 0x2222]);
    assert_eq!(image.segments[0].family, Some(0x1111));
    assert_eq!(image.segments[2].family, Some(0x2222));
    let mut mem = Mem::new();
    mem.bank(BankKind::Flash, 0x1000_0000, 0x2000).unwrap();
    load(&mut mem, &image).unwrap();
    assert_eq!(mem.read(0x1000_0000, 2).unwrap(), 0x0201);
    assert_eq!(mem.read(0x1000_0100, 1).unwrap(), 3);
}

#[test]
fn elf_preserves_run_addresses_symbols_and_source_lines() {
    let image = elf(&elf32_image(&line_program_v4(0x2000_0000))).unwrap();
    assert_eq!(image.entry, Some(0x2000_0000));
    assert_eq!(image.segments.len(), 1);
    assert_eq!(image.segments[0].load, 0x1000_1000);
    assert_eq!(image.segments[0].run, 0x2000_0000);
    assert_eq!(image.segments[0].bytes, [0xde, 0xad, 0xbe, 0xef]);
    let symbol = image.symbol("main").unwrap();
    assert_eq!(symbol.address, 0x2000_0000);
    assert_eq!(symbol.size, 4);
    assert_eq!(image.lookup(0x2000_0002), Some(("main", 2)));
    let line = image.line(0x2000_0001).unwrap();
    assert_eq!(line.file, "main.c");
    assert_eq!(line.line, 42);
    assert!(image.line(0x2000_0002).is_none());

    let mut mem = Mem::new();
    let flash = mem.bank(BankKind::Flash, 0x1000_0000, 0x2000).unwrap();
    mem.poke(flash, 0x1004, &[1, 2, 3, 4]).unwrap();
    load(&mut mem, &image).unwrap();
    assert_eq!(mem.read(0x1000_1000, 4).unwrap(), 0xefbe_adde);
    assert_eq!(mem.read(0x1000_1004, 4).unwrap(), 0x0403_0201);
}

#[test]
fn dwarf5_is_read_and_unknown_versions_are_skipped() {
    let image = elf(&elf32_image(&line_program_v5(0x2000_0000))).unwrap();
    // The program starts with file 1 and switches to file 0.
    assert_eq!(image.line(0x2000_0000).unwrap().file, "d1/main.c");
    assert_eq!(image.line(0x2000_0002).unwrap().file, "d0/first.c");
    assert_eq!(image.line(0x2000_0002).unwrap().line, 42);
    assert!(image.line(0x2000_0004).is_none());
    let unknown = line_unit(6, &[], &[]);
    let image = elf(&elf32_image(&unknown)).unwrap();
    assert_eq!(image.segments.len(), 1);
    assert!(image.lines.is_empty());

    let mut damaged = line_program_v4(0x2000_0000);
    damaged.truncate(damaged.len() - 2);
    let image = elf(&elf32_image(&damaged)).unwrap();
    assert_eq!(image.segments.len(), 1);
    assert!(image.lines.is_empty());
}

#[test]
fn reserved_addresses_inside_a_segment_are_not_loaded() {
    let mut bytes = elf32_image(&line_program_v4(0x2000_0000));
    let table = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;
    let section = table + 4 * 40;
    put32(&mut bytes, section + 4, 8);
    put32(&mut bytes, section + 8, 2);
    put32(&mut bytes, section + 12, 0x2000_0001);
    put32(&mut bytes, section + 20, 2);
    let program = u32::from_le_bytes(bytes[28..32].try_into().unwrap()) as usize;
    let data = u32::from_le_bytes(bytes[program + 4..program + 8].try_into().unwrap());
    // Another segment of the file reserves the same addresses: this one keeps its bytes.
    put32(&mut bytes, section + 16, data + 0x100);
    assert_eq!(elf(&bytes).unwrap().segments.len(), 1);
    put32(&mut bytes, section + 16, data + 1);
    let parts: Vec<_> = elf(&bytes)
        .unwrap()
        .segments
        .into_iter()
        .map(|part| (part.load, part.run, part.bytes))
        .collect();
    assert_eq!(
        parts,
        [
            (0x1000_1000, 0x2000_0000, vec![0xde]),
            (0x1000_1003, 0x2000_0003, vec![0xef])
        ]
    );
    put32(&mut bytes, section + 8, 0x402);
    assert_eq!(elf(&bytes).unwrap().segments.len(), 1);
}

#[test]
fn end_rows_sort_before_rows_at_the_same_address() {
    let mut tables = line_program_v4(0x2000_0002);
    tables.extend_from_slice(&line_program_v4(0x2000_0000));
    let image = elf(&elf32_image(&tables)).unwrap();
    assert_eq!(image.line(0x2000_0002).unwrap().line, 42);
}

fn uf2_absolute_block() -> Vec<u8> {
    let mut block = uf2_family_block(Some(0xe48b_ff57), 0, 2, 0x10ff_ff00, &[0xef; 256]);
    put32(&mut block, 8, 0xa000);
    put32(&mut block, 32 + 256, 0x9957_e304);
    block
}

#[test]
fn picotool_absolute_block_is_ignored() {
    let mut bytes = uf2_absolute_block();
    bytes.extend_from_slice(&uf2_family_block(Some(0xe48b_ff59), 0, 1, 0x1000_0000, &[7]));
    let image = uf2(&bytes).unwrap();
    assert_eq!(image.families, [0xe48b_ff59]);
    assert_eq!(image.segments.len(), 1);
    assert_eq!(image.segments[0].family, Some(0xe48b_ff59));
    assert_eq!(image.segments[0].bytes, [7]);
}

#[test]
fn real_arm_and_riscv_elfs_match_binutils() {
    let arm = elf(include_bytes!("../fixtures/arm-mistakes.elf")).unwrap();
    assert_eq!(arm.entry, Some(0x1000_01e9));
    assert_eq!(arm.segments.len(), 2);
    assert_eq!(arm.segments[1].load, 0x1000_28d4);
    assert_eq!(arm.segments[1].run, 0x2000_00c0);
    assert_eq!(arm.symbol("main").unwrap().address, 0x1000_0460);
    assert_eq!(arm.line(0x1000_0348).unwrap().line, 16);
    assert!(arm.line(0x1000_0348).unwrap().file.ends_with("mistakes.c"));
    let v5_line = arm.line(0x1000_1e0c).unwrap();
    assert_eq!(v5_line.line, 36);
    assert!(v5_line.file.contains("/pico_bit_ops/bit_ops_aeabi.S"));
    assert_eq!(arm.line(0x1000_1e0e).unwrap().line, 37);
    let mut mem = Mem::new();
    mem.bank(BankKind::Flash, 0x1000_0000, 0x40000).unwrap();
    load(&mut mem, &arm).unwrap();
    assert_eq!(mem.read(0x1000_0000, 4).unwrap(), 0x4b32_b500);

    let riscv = elf(include_bytes!("../fixtures/riscv-rust.elf")).unwrap();
    assert_eq!(riscv.entry, Some(0x4201_0072));
    assert_eq!(riscv.segments.len(), 4);
    assert_eq!(riscv.segments[0].load, 0x4038_0000);
    assert_eq!(riscv.segments[0].bytes.len(), 0x9f8);
    assert_eq!(riscv.symbol("_trap_section_origin").unwrap().address, 0x4038_0000);
    assert!(riscv.line(0x4201_0072).is_none());
}

#[test]
fn malformed_images_are_rejected() {
    assert!(elf(&[0x7f, b'E', b'L', b'F']).is_err());
    let mut block = uf2_block(0x1000_1000, &[1, 2, 3, 4]);
    put32(&mut block, 508, 0);
    assert!(uf2(&block).is_err());
    assert!(uf2(&block[..511]).is_err());
}
