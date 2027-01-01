//! A chip that sits on a board while the test keeps a hand on it, for its USB cable or a
//! look into its memory.

use silicon::chip::{BitRow, BitWires, Chip, Finding, I2cAnswer, I2cRow, I2cWires, Pad, Run, Stamped, Supply};
use silicon::elf::Image;
use silicon::time::Ps;
use std::sync::{Arc, Mutex};

pub struct Shared<C>(pub Arc<Mutex<C>>);

impl<C> Shared<C> {
    pub fn new(chip: C) -> Self {
        Self(Arc::new(Mutex::new(chip)))
    }
}

impl<C> Clone for Shared<C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<C: Chip> Chip for Shared<C> {
    fn run(&mut self, until: Ps) -> Run {
        self.0.lock().unwrap().run(until)
    }
    fn wake(&self) -> Ps {
        self.0.lock().unwrap().wake()
    }
    fn stop_on(&mut self, pins: u128) -> bool {
        self.0.lock().unwrap().stop_on(pins)
    }
    fn pad(&self, pin: u8) -> Pad {
        self.0.lock().unwrap().pad(pin)
    }
    fn set_pad(&mut self, t: Ps, pin: u8, volts: f64) {
        self.0.lock().unwrap().set_pad(t, pin, volts);
    }
    fn pad_count(&self) -> usize {
        self.0.lock().unwrap().pad_count()
    }
    fn pad_name(&self, pin: u8) -> Option<&'static str> {
        self.0.lock().unwrap().pad_name(pin)
    }
    fn supply(&self, index: u8) -> Option<Supply> {
        self.0.lock().unwrap().supply(index)
    }
    fn set_supply(&mut self, t: Ps, index: u8, volts: f64) {
        self.0.lock().unwrap().set_supply(t, index, volts);
    }
    fn current(&mut self, index: u8) -> f64 {
        self.0.lock().unwrap().current(index)
    }
    fn power(&mut self, t: Ps, on: bool) {
        self.0.lock().unwrap().power(t, on);
    }
    fn reset(&mut self, t: Ps, asserted: bool) {
        self.0.lock().unwrap().reset(t, asserted);
    }
    fn load(&mut self, image: &Image) -> Result<(), String> {
        self.0.lock().unwrap().load(image)
    }
    fn drain_events(&mut self) -> Vec<Stamped> {
        self.0.lock().unwrap().drain_events()
    }
    fn drain_findings(&mut self) -> Vec<Finding> {
        self.0.lock().unwrap().drain_findings()
    }
    fn pass_bits(&mut self, wires: &[BitWires]) {
        self.0.lock().unwrap().pass_bits(wires);
    }
    fn drain_bits(&mut self) -> Vec<BitRow> {
        self.0.lock().unwrap().drain_bits()
    }
    fn pass_i2c(&mut self, wires: &[I2cWires]) {
        self.0.lock().unwrap().pass_i2c(wires);
    }
    fn drain_i2c(&mut self) -> Vec<I2cRow> {
        self.0.lock().unwrap().drain_i2c()
    }
    fn answer_i2c(&mut self, wires: I2cWires, answer: Option<I2cAnswer>) {
        self.0.lock().unwrap().answer_i2c(wires, answer);
    }
}
