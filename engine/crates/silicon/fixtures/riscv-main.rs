//! esp-hal without any vendor code: serial text, a pin toggled by a timer
//! interrupt, and a panic at the end.
#![no_std]
#![no_main]

use core::cell::RefCell;
use core::fmt::Write;
use critical_section::Mutex;
use esp_hal::gpio::{Level, Output, OutputConfig};
use esp_hal::time::{Duration, Instant};
use esp_hal::timer::timg::TimerGroup;
use esp_hal::timer::PeriodicTimer;
use esp_hal::uart::{Config, Uart};
use esp_hal::{handler, main, Blocking};

esp_bootloader_esp_idf::esp_app_desc!();

static SHARED: Mutex<RefCell<Option<(PeriodicTimer<'static, Blocking>, Output<'static>, u32)>>> = Mutex::new(RefCell::new(None));

#[handler]
fn tick() {
    critical_section::with(|cs| {
        if let Some((timer, led, n)) = SHARED.borrow_ref_mut(cs).as_mut() {
            timer.clear_interrupt();
            led.toggle();
            *n += 1;
        }
    });
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let p = unsafe { esp_hal::peripherals::Peripherals::steal() };
    if let Ok(mut u) = Uart::new(p.UART0, Config::default()) {
        let _ = writeln!(u, "{info}");
        let _ = u.flush();
    }
    loop {}
}

#[main]
fn main() -> ! {
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(esp_hal::clock::CpuClock::max()));
    #[cfg(feature = "c3")]
    let (tx, rx) = (p.GPIO21, p.GPIO20);
    #[cfg(feature = "c6")]
    let (tx, rx) = (p.GPIO16, p.GPIO17);
    let mut uart = Uart::new(p.UART0, Config::default()).unwrap().with_tx(tx).with_rx(rx);
    writeln!(uart, "Hello from Rust at {} MHz", esp_hal::clock::Clocks::get().cpu_clock.as_mhz()).unwrap();

    let group = TimerGroup::new(p.TIMG0);
    let mut timer = PeriodicTimer::new(group.timer0);
    timer.set_interrupt_handler(tick);
    timer.listen();
    timer.start(Duration::from_millis(5)).unwrap();
    let led = Output::new(p.GPIO7, Level::Low, OutputConfig::default());
    critical_section::with(|cs| SHARED.borrow_ref_mut(cs).replace((timer, led, 0)));

    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(101) {}
    let n = critical_section::with(|cs| SHARED.borrow_ref(cs).as_ref().unwrap().2);
    writeln!(uart, "{n} ticks in 101 ms").unwrap();
    uart.flush().unwrap();
    panic!("the end");
}
