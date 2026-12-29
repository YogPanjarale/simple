//! Programs wait in loops: they read a register again and again until it changes. Such a round is
//! done once instruction by instruction; as long as it would come out the same, its repetitions are
//! only counted. The result is that of all the steps, to the cycle.

use crate::soc::{Port, Soc};
use crate::Rp2040;
use arm::{Cpu, State};
use silicon::core::{Bus, Processor};

/// Bytes between the ends of a loop that is looked at for rounds without effect. Own choice: a
/// program that waits does so in a few instructions.
const LONGEST_LOOP: u32 = 128;

/// Most instructions of a loop that is remembered. Own choice, as above.
const MOST_STEPS: usize = 16;

/// Where a round begins, and how the core was there.
pub(crate) struct Round {
    pub pc: u32,
    state: State,
}

/// A loop without effect, and what it depends on.
#[derive(Default)]
pub(crate) struct Loop {
    /// The core before each instruction, with the cycles gone since the first.
    steps: Vec<(State, u64)>,
    /// Cycles of a round; 0 while it is not known yet.
    length: u64,
    /// The instruction the core is at.
    at: usize,
}

/// What a round read from the bus: address, size, whether as an instruction, and the answer.
pub(crate) type Read = (u32, u32, bool, u32);

impl Round {
    /// Whether the core is in the same loop after a jump back from `from` to `to`.
    pub fn is_within(&self, from: u32, to: u32) -> bool {
        (to..=from).contains(&self.pc)
    }
}

/// A jump back that may close a loop.
pub(crate) fn is_short_jump_back(from: u32, to: u32) -> bool {
    from.wrapping_sub(to) < LONGEST_LOOP
}

fn same_answer(soc: &mut Soc, core: usize, read: Read) -> bool {
    let (address, size, code, value) = read;
    let mut port = Port { soc, core };
    match code {
        true => port.fetch(address) == Ok((value as u16, 0)),
        false => port.soc.repeatable(address) && port.read(address, size).is_ok_and(|answer| answer.0 == value),
    }
}

impl Rp2040 {
    /// The core as it is now may be the start of a loop without effect. Nobody else may do
    /// anything until the round is over. None with a debugger, who wants to see every step.
    pub(crate) fn start_round(&mut self, core: usize) -> Option<Round> {
        self.soc.disturbed = false;
        let cpu = &self.cores[core];
        let state = cpu.state().filter(|_| !self.debugged)?;
        Some(Round { pc: cpu.pc, state })
    }

    /// The core is where it was at the start of `round`. If it also is how it was, and did
    /// nothing in between that mattered, it does the same again until `limit`.
    pub(crate) fn round_closed(&mut self, core: usize, limit: u64, round: &mut Option<Round>) {
        let quiet = !self.soc.disturbed;
        let next = self.start_round(core);
        let same =
            quiet && matches!((round.as_ref(), next.as_ref()), (Some(before), Some(now)) if before.state == now.state);
        *round = next;
        if same && self.cores[core].cycles < limit {
            self.learn_loop(core, limit);
            *round = self.start_round(core);
        }
    }

    /// Does one more round and writes down all of it, then the rest without steps.
    fn learn_loop(&mut self, core: usize, limit: u64) {
        let start = self.cores[core].cycles;
        let first = self.cores[core].state();
        let mut steps = std::mem::take(&mut self.loops[core]).steps;
        steps.clear();
        self.soc.reads[core].clear();
        self.soc.writes_down = true;
        // The round is known to have no effect, but it may be too long or cut off by the limit.
        while steps.len() < MOST_STEPS && self.cores[core].cycles < limit {
            let cpu = &self.cores[core];
            let Some(state) = cpu.state() else { break };
            steps.push((state, cpu.cycles - start));
            self.step(core);
            if self.cores[core].state() == first {
                self.loops[core].length = self.cores[core].cycles - start;
                break;
            }
        }
        self.soc.writes_down = false;
        self.loops[core].steps = steps;
        self.resume_loop(core, limit);
    }

    /// Lets the core go on in the loop it is known to be in, up to the first instruction that does
    /// not begin before `limit`. Does nothing if anything is not as it was.
    pub(crate) fn resume_loop(&mut self, core: usize, limit: u64) {
        let known = &self.loops[core];
        let cpu = &self.cores[core];
        let limit = limit.min(cpu.wake().unwrap_or(u64::MAX));
        if known.length == 0 || cpu.cycles >= limit {
            return;
        }
        let here = cpu.state().filter(|_| !self.debugged);
        let same = here == Some(known.steps[known.at].0) && !self.is_interrupted(core) && self.all_read_again(core);
        if !same {
            self.loops[core].length = 0;
            return;
        }
        let known = &mut self.loops[core];
        let cpu: &mut Cpu = &mut self.cores[core];
        let from = known.steps[known.at].1;
        let gone = from + (limit - cpu.cycles);
        let (rounds, rest) = (gone / known.length, gone % known.length);
        let next = known.steps.iter().position(|step| step.1 >= rest);
        let (at, end) = match next {
            Some(at) => (at, rounds * known.length + known.steps[at].1),
            None => (0, (rounds + 1) * known.length),
        };
        // When the last instruction before that began.
        let last = match at {
            0 => end - known.length + known.steps[known.steps.len() - 1].1,
            at => end - known.steps[at].1 + known.steps[at - 1].1,
        };
        self.soc.now = self.soc.now.max(cpu.cycles + (last - from));
        self.busy += end - from;
        cpu.skip_to(cpu.cycles + (end - from));
        cpu.restore(&known.steps[at].0);
        known.at = at;
    }

    fn all_read_again(&mut self, core: usize) -> bool {
        let reads = std::mem::take(&mut self.soc.reads[core]);
        // A register may answer differently later in the round if it depends on the time;
        // `repeatable` rules that out from the first instruction on.
        self.soc.now = self.soc.now.max(self.cores[core].cycles);
        let same = reads.iter().all(|&read| same_answer(&mut self.soc, core, read));
        self.soc.reads[core] = reads;
        same
    }
}
