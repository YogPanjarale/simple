//! The control lines of a small display: which of them are wired to nothing, and what that does.

use crate::design::NodeId;
use crate::device::{Build, Context};
use silicon::chip::Severity;

/// A pin that no other pin shares a net with.
pub(super) fn open(build: &Build, node: Option<NodeId>) -> bool {
    node.is_some_and(|node| build.design.nodes[node].pins <= 1)
}

/// What to say about the lines that lead nowhere. An open input is taken as low, as with the
/// other parts: the select is then always active, every byte is a command and the reset holds.
#[derive(Default)]
pub(super) struct Loose {
    pub select: bool,
    pub command: bool,
    pub reset: bool,
    pub part: String,
    told: bool,
}

impl Loose {
    pub fn tell(&mut self, context: &mut Context) {
        if std::mem::replace(&mut self.told, true) {
            return;
        }
        let part = &self.part;
        let lines = [
            (
                self.reset,
                "RST",
                "the display stays in reset: tie it to a pin or to the supply",
            ),
            (
                self.command,
                "DC",
                "every byte is taken as a command, so nothing is drawn",
            ),
            (
                self.select,
                "CS",
                "the display listens all the time: tie it to ground or to a pin",
            ),
        ];
        for (loose, name, what) in lines {
            if loose {
                context.note(
                    Severity::Warning,
                    "display-wiring",
                    format!("{name} of {part} is not connected, {what}"),
                );
            }
        }
    }
}
