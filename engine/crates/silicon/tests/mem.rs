use silicon::mem::{BankId, BankKind, Fault, MapError, Mem, PAGE_SIZE};

#[test]
fn banks_map_every_page_and_aliases_remain_little_endian() {
    let mut mem = Mem::new();
    let ram = mem.bank(BankKind::Ram, 0x0000, 0x20000).unwrap();
    let flash = mem.bank(BankKind::Flash, 0x20000, 0x20000).unwrap();
    mem.map(0x8000_0000, flash, PAGE_SIZE).unwrap();
    mem.poke(ram, 0x1fff, &[0x11, 0x22, 0x33, 0x44]).unwrap();
    mem.poke(flash, 0x10100, &[0xde, 0xad, 0xbe, 0xef]).unwrap();
    assert_eq!(mem.read(0x1fff, 2).unwrap(), 0x2211);
    assert_eq!(mem.read(0x2000, 2).unwrap(), 0x3322);
    mem.poke(ram, 0x10000, &[0x5a]).unwrap();
    assert_eq!(mem.read(0x10000, 1).unwrap(), 0x5a);
    assert_eq!(mem.read(0x30100, 4).unwrap(), 0xefbeadde);
    assert_eq!(mem.read(0x8000_0101, 2).unwrap(), 0xbead);
    assert_eq!(mem.read(0x8000_0100, 4).unwrap(), 0xefbeadde);
}

#[test]
fn invalid_mappings_are_rejected_without_partial_changes() {
    let mut mem = Mem::new();
    let ram = mem.bank(BankKind::Ram, 0, 3 * PAGE_SIZE).unwrap();
    assert_eq!(mem.map(1, ram, 0), Err(MapError::Unaligned));
    assert_eq!(mem.map(PAGE_SIZE, ram, 1), Err(MapError::Unaligned));
    assert_eq!(mem.map(0x4000_0000, ram, 3 * PAGE_SIZE), Err(MapError::OutOfBounds));
    assert_eq!(mem.map(0x4000_0000, BankId(99), 0), Err(MapError::UnknownBank));
    assert_eq!(mem.map(0, ram, 0), Err(MapError::Overlap));
    assert_eq!(mem.map(0xffff_0000, ram, 0), Err(MapError::AddressOverflow));
    assert_eq!(mem.read(0xffff_0000, 1), Err(Fault::Unmapped));
}

#[test]
fn faults_never_partially_write_or_invalidate() {
    let mut mem = Mem::new();
    let ram = mem.bank(BankKind::Ram, 0, PAGE_SIZE).unwrap();
    mem.bank(BankKind::Flash, PAGE_SIZE, PAGE_SIZE).unwrap();
    mem.poke(ram, PAGE_SIZE - 1, &[0x12]).unwrap();
    let version = mem.version(0);
    assert_eq!(mem.write(PAGE_SIZE - 1, 2, 0xabcd), Err(Fault::ReadOnly));
    assert_eq!(mem.read(PAGE_SIZE - 1, 1).unwrap(), 0x12);
    assert_eq!(mem.version(0), version);
    assert_eq!(mem.write(u32::MAX, 2, 0xabcd), Err(Fault::Unmapped));
    assert_eq!(mem.read(u32::MAX, 2), Err(Fault::Unmapped));
    mem.bank(BankKind::Ram, 2 * PAGE_SIZE, PAGE_SIZE).unwrap();
    assert_eq!(mem.write(PAGE_SIZE - 1, 4, 0x4433_2211), Err(Fault::ReadOnly));
    assert_eq!(mem.read(PAGE_SIZE - 1, 1).unwrap(), 0x12);
}

#[test]
fn versions_are_per_page_and_loading_invalidates_all_aliases() {
    let mut mem = Mem::new();
    let ram = mem.bank(BankKind::Ram, 0, 2 * PAGE_SIZE).unwrap();
    mem.map(0x8000_0000, ram, 0).unwrap();
    assert_eq!(mem.version(0), 0);
    mem.write(0, 1, 0x66).unwrap();
    assert_eq!(mem.version(0), 1);
    assert_eq!(mem.version(0x8000_0000), 1);
    assert_eq!(mem.version(PAGE_SIZE), 0);
    mem.write(PAGE_SIZE, 1, 0x77).unwrap();
    assert_eq!(mem.version(0), 1);
    assert_eq!(mem.version(PAGE_SIZE), 1);
    assert_eq!(mem.version(0x8000_0000 + PAGE_SIZE), 1);
    mem.poke(ram, PAGE_SIZE - 1, &[0x11, 0x22]).unwrap();
    assert_eq!(mem.version(0), 2);
    assert_eq!(mem.version(PAGE_SIZE), 2);
    assert_eq!(mem.version(0x8000_0000), 2);
    assert_eq!(mem.version(0x8000_0000 + PAGE_SIZE), 2);
}

#[test]
fn read_only_fault_and_bank_ids_do_not_wrap() {
    let mut mem = Mem::new();
    let flash = mem.bank(BankKind::Flash, 0x10000, PAGE_SIZE).unwrap();
    mem.map(0x8000_0000, flash, 0).unwrap();
    mem.poke(flash, 0, &[0xde]).unwrap();
    assert_eq!(mem.read(0x8000_0000, 1).unwrap(), 0xde);
    assert_eq!(mem.write(0x8000_0000, 1, 0x55), Err(Fault::ReadOnly));
    let mut ids = Vec::new();
    for index in 0..300 {
        let base = (index + 4) * PAGE_SIZE;
        ids.push(mem.bank(BankKind::Ram, base, 0).unwrap());
    }
    assert_eq!(ids[299], BankId(300));
    assert_eq!(mem.read(0x30000, 1), Err(Fault::Unmapped));
}
