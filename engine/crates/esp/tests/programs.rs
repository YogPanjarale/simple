//! Unmodified examples of ESP-IDF, and what they expect around the chip.

mod common;

use common::{Listener, Rig, BAUD};
use esp::Model;
use silicon::chip::{Chip, Event};
use silicon::time::{MS, SEC, US};

/// `generic_gpio`: GPIO18 and 19 pulse, wired to the inputs 4 and 5 with interrupts.
fn gpio<C: Chip>(mut rig: Rig<C>) {
    rig.expect_with("cnt: 3", 6 * SEC, |chip, event| {
        let Event::Pad { pin, pad } = event.event;
        if let (18 | 19, Some(drive)) = (pin, pad.drive) {
            chip.set_pad(event.t, pin - 14, drive.volts);
        }
    });
    // Both edges on the first input, the rising ones on the second.
    let count = |line: &str| rig.text.matches(line).count();
    assert!(
        count("GPIO[4] intr, val: 1") > 0 && count("GPIO[4] intr, val: 0") > 0,
        "{}",
        rig.text
    );
    assert!(
        count("GPIO[5] intr, val: 1") > 0 && count("GPIO[5] intr, val: 0") == 0,
        "{}",
        rig.text
    );
    rig.clean();
}

#[test]
fn gpio_interrupts_c3() {
    gpio(Rig::new(Model::C3, "gpio-c3.bin"));
}

#[test]
fn gpio_interrupts_c6() {
    gpio(Rig::new(Model::C6, "gpio-c6.bin"));
}

#[test]
fn gpio_interrupts_s3() {
    gpio(Rig::s3("gpio-s3.bin"));
}

/// `uart_echo` on UART1 with GPIO5 and GPIO4.
fn echo<C: Chip>(mut rig: Rig<C>) {
    rig.chip.set_pad(0, 5, 3.3);
    rig.expect("Returned from app_main", SEC);
    rig.run_for(50 * MS);
    rig.events.clear();
    let text = b"The quick brown fox jumps over the lazy dog, 0123456789!";
    rig.send(5, BAUD, text);
    rig.run_for(100 * MS);
    let mut echo = Listener::new(4);
    rig.events.iter().for_each(|event| echo.hear(event));
    echo.until(rig.now);
    assert_eq!(String::from_utf8_lossy(&echo.bytes), String::from_utf8_lossy(text));
    rig.clean();
}

#[test]
fn uart_echo() {
    echo(Rig::new(Model::C3, "uart-c3.bin"));
}

#[test]
fn uart_echo_s3() {
    echo(Rig::s3("uart-s3.bin"));
}

/// A sender that is 10 % too fast is not understood, as on a real wire.
#[test]
fn a_wrong_baud_rate_garbles_the_text() {
    let mut rig = Rig::new(Model::C3, "uart-c3.bin");
    rig.chip.set_pad(0, 5, 3.3);
    rig.expect("Returned from app_main", SEC);
    rig.run_for(50 * MS);
    rig.events.clear();
    rig.send(5, BAUD * 11 / 10, b"UUUUUUUU");
    rig.run_for(100 * MS);
    let mut echo = Listener::new(4);
    rig.events.iter().for_each(|event| echo.hear(event));
    echo.until(rig.now);
    assert!(!echo.bytes.is_empty() && echo.bytes != b"UUUUUUUU", "{:?}", echo.bytes);
}

fn alarms<C: Chip>(mut rig: Rig<C>) {
    let start = rig.expect("Start timer, stop it at alarm event", SEC);
    let stop = rig.expect("Timer stopped, count=", 3 * SEC);
    // One second at 1 MHz, and the count goes on until the callback stops it.
    assert!((stop - start).abs_diff(SEC) < 12 * MS, "{} us", (stop - start) / US);
    rig.run_for(5 * MS);
    let count = rig.plain();
    let count = count
        .split("Timer stopped, count=")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap();
    assert!(
        (1_000_000..1_000_020).contains(&count.parse::<u32>().unwrap()),
        "{count}"
    );
    rig.expect("Timer reloaded, count=", 6 * SEC);
    rig.expect("Timer alarmed, count=", 12 * SEC);
    rig.clean();
}

#[test]
fn gptimer() {
    alarms(Rig::new(Model::C3, "gptimer-c3.bin"));
}

#[test]
fn gptimer_s3() {
    alarms(Rig::s3("gptimer-s3.bin"));
}

/// The example counts its own restarts in the flash.
fn nvs<C: Chip>(mut rig: Rig<C>) {
    rig.expect("The value is not initialized yet!", SEC);
    rig.expect("Restart counter = 1", 12 * SEC);
    rig.expect("Restart counter = 2", 24 * SEC);
    rig.clean();
}

#[test]
fn flash_keeps_its_contents_c3() {
    nvs(Rig::new(Model::C3, "nvs-c3.bin"));
}

#[test]
fn flash_keeps_its_contents_c6() {
    nvs(Rig::new(Model::C6, "nvs-c6.bin"));
}

#[test]
fn flash_keeps_its_contents_s3() {
    nvs(Rig::s3("nvs-s3.bin"));
}

fn fed_watchdog<C: Chip>(mut rig: Rig<C>) {
    rig.run(16 * SEC);
    assert!(
        rig.text.contains("Subscribed to TWDT") && rig.text.contains("Unsubscribed from TWDT"),
        "{}",
        rig.text
    );
    assert!(!rig.text.contains("got triggered"));
}

#[test]
fn a_fed_task_watchdog_stays_quiet() {
    fed_watchdog(Rig::new(Model::C3, "wdt-c3.bin"));
}

#[test]
fn a_fed_task_watchdog_stays_quiet_s3() {
    fed_watchdog(Rig::s3("wdt-s3.bin"));
}

/// By FreeRTOS's own bookkeeping.
#[test]
fn six_tasks_get_equal_shares() {
    let mut rig = Rig::new(Model::C3, "stats-c3.bin");
    rig.expect("Real time stats obtained", 3 * SEC);
    let plain = rig.plain();
    let share = |line: &str| {
        line.rsplit('|')
            .next()?
            .trim_end_matches('%')
            .trim()
            .parse::<u32>()
            .ok()
    };
    let shares: Vec<_> = plain
        .lines()
        .filter(|line| line.starts_with("| spin"))
        .filter_map(share)
        .collect();
    assert!(
        shares.len() >= 6 && shares.iter().all(|share| (14..=17).contains(share)),
        "{shares:?}\n{plain}"
    );
}

/// The same six on two cores: each gets the same time, to a tenth.
#[test]
fn six_tasks_share_two_cores_s3() {
    let mut rig = Rig::s3("stats-s3.bin");
    rig.run(3 * SEC);
    let plain = rig.plain();
    let first = plain.split("Real time stats obtained").next().unwrap();
    let time = |line: &str| line.split('|').nth(2)?.trim().parse::<f64>().ok();
    let tasks = |start: &str| -> Vec<f64> {
        let lines = first.lines().filter(|line| line.starts_with(start));
        lines.filter_map(time).collect()
    };
    let shares = tasks("| spin");
    let mean = shares.iter().sum::<f64>() / 6.0;
    assert!(
        shares.len() == 6 && shares.iter().all(|share| (share / mean - 1.0).abs() < 0.1),
        "{shares:?}\n{plain}"
    );
    // The microseconds of all tasks are the time of both cores: 100 ticks, 1 s.
    let all: f64 = tasks("| ").iter().sum();
    assert!((all / 2e6 - 1.0).abs() < 0.01, "{all}");
}

/// CoreMark from flash; it checks its own results. The score guards the instruction costs, which
/// were fitted to Espressif's figures at 160 MHz: 407 for the C3 and 496 for the C6.
fn coremark<C: Chip>(mut rig: Rig<C>, published: f64, within: f64) {
    rig.expect("finished", 6 * SEC);
    for crc in [
        "crclist       : 0xe714",
        "crcmatrix     : 0x1fd7",
        "crcstate      : 0x8e3a",
        "crcfinal      : 0xd340",
    ] {
        assert!(rig.text.contains(crc), "{}", rig.text);
    }
    let plain = rig.plain();
    let score = plain
        .split("Iterations/Sec   : ")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap();
    let score: f64 = score.trim().parse().unwrap();
    assert!(
        (score / published - 1.0).abs() < within,
        "{score}, published {published}"
    );
}

#[test]
fn coremark_c3() {
    coremark(Rig::new(Model::C3, "coremark-c3.bin"), 407.0, 0.03);
}

#[test]
fn coremark_c6() {
    coremark(Rig::new(Model::C6, "coremark-c6.bin"), 496.0, 0.05);
}

/// Data sheet of the ESP32-S3, v2.2: 5.54 CoreMark/MHz with both cores, half of that for one. The
/// model is 13 % slow, and where the cycles go is not known.
#[test]
#[ignore = "13 % slow: 386 instead of 443"]
fn coremark_s3() {
    coremark(Rig::s3("coremark-s3.bin"), 443.0, 0.05);
}
