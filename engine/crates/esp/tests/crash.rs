//! Crashes of an ESP-IDF program, reported with functions, lines and callers.

mod common;

use common::code::{addi, lw, RAM};
use common::{chip, fixture, Listener, Rig};
use esp::{Esp, Model, Parts};
use silicon::chip::{Chip, Finding};
use silicon::elf;
use silicon::time::{MS, SEC};

/// Runs `fixtures/panic` from its ELF file until it says that it has survived: a null pointer,
/// abort() and a stack that runs over, one after each restart.
fn crashes(model: Model, program: &str, console: u8) {
    let symbols = elf::elf(&fixture(&format!("{program}.elf"))).unwrap();
    let mut chip = Esp::new(model, Parts::default()).unwrap();
    chip.load(&symbols).unwrap();
    let mut console = Listener::new(console);
    let mut findings: Vec<Finding> = Vec::new();
    let mut text = String::new();
    while !text.contains("survived") {
        assert!(chip.time() < 5 * SEC, "{text}\n{findings:#?}");
        chip.run(chip.time() + MS);
        chip.drain_events().iter().for_each(|event| console.hear(event));
        console.until(chip.time());
        text += &String::from_utf8_lossy(&std::mem::take(&mut console.bytes));
        findings.extend(chip.drain_findings());
    }
    let crashes: Vec<&Finding> = findings.iter().filter(|finding| finding.code == "crash").collect();
    let messages: Vec<&str> = crashes.iter().map(|finding| finding.message.as_str()).collect();
    assert!(messages.len() >= 2, "{messages:#?}");
    let null = messages[0];
    assert!(
        null.contains("fault at address 0x0000000c, in read_sensor+0x"),
        "{null}"
    );
    assert!(null.contains("main.c:13); called from app_main+0x"), "{null}");
    // The caller of app_main is found too.
    assert!(null.contains(" < main_task+0x"), "{null}");
    let abort = messages[1];
    assert!(abort.contains("abort() was called"), "{abort}");
    assert!(
        abort.contains(", in app_main+0x") && abort.contains("main.c:42)"),
        "{abort}"
    );
    let (function, _) = symbols.lookup(crashes[0].pc.unwrap()).unwrap();
    assert_eq!(function, "read_sensor");
    for round in ["round 1, reset reason 4", "round 2, reset reason 4"] {
        assert!(text.contains(round), "{text}");
    }
}

#[test]
fn crashes_name_the_line_and_the_callers_c3() {
    crashes(Model::C3, "panic-c3", 21);
}

#[test]
fn crashes_name_the_line_and_the_callers_c6() {
    crashes(Model::C6, "panic-c6", 16);
}

/// Without ESP-IDF's panic handler the processor's exception carries the calls itself.
#[test]
fn a_program_without_a_panic_handler_has_its_callers_in_the_exception() {
    // outer: room for 16 bytes, ra saved, calls inner; inner: loads from a null pointer.
    let program = [
        addi(2, 2, -16),
        0x0011_2623, // sw ra, 12(sp)
        0x00c0_00ef, // jal ra, +12
        0x0000_0013, // nop
        0x0000_0013, // nop
        addi(5, 0, 12),
        lw(6, 5, 0),
    ];
    let mut chip = chip(&program);
    let symbol = |name: &str, address, size| elf::Symbol {
        name: name.into(),
        address,
        size,
    };
    let mut image = elf::raw(&[0; 4], 0);
    image.symbols = vec![symbol("outer", RAM, 20), symbol("inner", RAM + 20, 8)];
    // Loading restarts the chip: the program is written again afterwards.
    chip.load(&image).unwrap();
    chip.run(chip.time() + MS / 5);
    for (index, word) in program.iter().enumerate() {
        assert!(chip.write(RAM + 4 * index as u32, 4, *word));
    }
    use silicon::core::Processor;
    chip.core().set_pc(RAM);
    assert!(chip.core().set_register(2, RAM + 0x1000));
    chip.drain_findings();
    chip.run(chip.time() + MS / 100);
    let findings = chip.drain_findings();
    let message = &findings
        .iter()
        .find(|finding| finding.code == "cpu-exception")
        .unwrap()
        .message;
    assert_eq!(
        message,
        "load access fault at inner+0x4, address 0x0000000c; called from outer+0xa"
    );
}

/// The two cores of the S3. The registers at the first crash are as ESP-IDF prints them. The stack
/// of the third runs over the heap below it: what breaks first is a lock of the C library, and
/// FreeRTOS notices.
#[test]
fn crashes_name_the_line_and_the_callers_s3() {
    let mut rig = Rig::s3("panic-s3.bin");
    rig.chip.set_symbols(&elf::elf(&fixture("panic-s3.elf")).unwrap());
    rig.expect("survived", 5 * SEC);
    let crashes: Vec<&str> = rig
        .findings
        .iter()
        .filter(|finding| finding.code == "crash")
        .map(|finding| finding.message.as_str())
        .collect();
    assert_eq!(crashes.len(), 3, "{crashes:#?}");
    for wanted in [
        "0x0000000c, in read_sensor+0x3 (",
        "main.c:13); called from app_main+0x",
    ] {
        assert!(crashes[0].contains(wanted), "{}", crashes[0]);
    }
    assert!(
        crashes[1].contains("(abort), in app_main") && crashes[1].contains("main.c:42"),
        "{}",
        crashes[1]
    );
    assert!(crashes[2].contains("(abort), in xQueueSemaphoreTake"), "{}", crashes[2]);
    for wanted in [
        "(LoadProhibited)",
        "EXCCAUSE: 0x0000001c",
        "EXCVADDR: 0x0000000c",
        "round 1, reset reason 4",
        "round 2, reset reason 4",
        "round 3, reset reason 4",
    ] {
        assert!(rig.text.contains(wanted), "{wanted}\n{}", rig.text);
    }
}
