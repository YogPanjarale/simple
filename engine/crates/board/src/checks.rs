//! Datasheet ratings checked against measurements from the solved circuit.

use crate::board::Board;
use crate::design::NodeId;
use crate::device::Levels;
use silicon::chip::{Finding, Severity};
use silicon::time::{MS, Ps};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const EVERY: Ps = 10 * MS;

#[derive(Default)]
pub(crate) struct Audit {
    pub(crate) next: Ps,
    rounds: u64,
    streaks: BTreeMap<String, (Ps, f64, bool)>,
    told: BTreeSet<String>,
}

impl Audit {
    fn once(&mut self, key: String) -> bool {
        self.told.insert(key)
    }

    fn persists(&mut self, key: String, wrong: Option<f64>, count: Ps, now: Ps) -> bool {
        let Some(value) = wrong else {
            self.streaks.remove(&key);
            return false;
        };
        let entry = self.streaks.entry(key).or_insert((now, value, false));
        if (value - entry.1).abs() > 0.03 * value.abs().max(entry.1.abs()) + 0.01 {
            (entry.0, entry.2) = (now, false);
        }
        entry.1 = value;
        let due = !entry.2 && now - entry.0 >= (count - 1) * EVERY;
        entry.2 |= due;
        due
    }
}

fn unit(value: f64, suffix: &str) -> String {
    let absolute = value.abs();
    let (scale, prefix) = if absolute >= 0.9995 {
        (1.0, "")
    } else if absolute >= 0.9995e-3 {
        (1e3, "m")
    } else if absolute >= 0.9995e-6 {
        (1e6, "u")
    } else {
        (1e9, "n")
    };
    format!("{:.6} {prefix}{suffix}", value * scale)
}

/// IPC-2221B 6.2: I = k dT^0.44 A^0.725, with area in square mil.
fn track_rise(amps: f64, width: f64, thickness: f64, inner: bool) -> f64 {
    let area = width * thickness / (0.0254 * 0.0254);
    let coefficient = if inner { 0.024 } else { 0.048 };
    (amps.abs() / (coefficient * area.powf(0.725))).powf(1.0 / 0.44)
}

pub(crate) fn audit(board: &mut Board) {
    board.audit.rounds += 1;
    let now = board.t;
    let mut found = Vec::new();

    for rated in board.limits.clone() {
        let part = &board.design.parts[rated.part].id;
        let nodes = board.elements[rated.element].nodes();
        let amps = board.element_amps(rated.element).abs();
        if rated.limit.amps > 0.0 {
            let wrong = (amps > 1.02 * rated.limit.amps).then_some(amps);
            let key = format!("over-current:{}", rated.element);
            if board.audit.persists(key, wrong, 2, now) {
                let severity = if amps > 2.0 * rated.limit.amps {
                    Severity::Error
                } else {
                    Severity::Warning
                };
                found.push(
                    Finding::new(
                        now,
                        severity,
                        "over-current",
                        format!(
                            "the {} of {part} carries {}, rated for {}; {}",
                            rated.what,
                            unit(amps, "A"),
                            unit(rated.limit.amps, "A"),
                            rated.limit.source
                        ),
                    )
                    .of(part)
                    .measured(amps, rated.limit.amps, "A", &rated.limit.source)
                    .across((board.volts(nodes[0]) - board.volts(nodes[1])).abs()),
                );
            }
        }
        if rated.limit.volts > 0.0 {
            let across = board.volts(nodes[0]) - board.volts(nodes[1]);
            let volts = if rated.limit.reverse {
                (-across).max(0.0)
            } else {
                across.abs()
            };
            if volts > 1.01 * rated.limit.volts && board.audit.once(format!("over-voltage:{}", rated.element)) {
                found.push(
                    Finding::new(
                        now,
                        Severity::Error,
                        "over-voltage",
                        format!(
                            "{part} saw {} across its {}, rated for {}; {}",
                            unit(volts, "V"),
                            rated.what,
                            unit(rated.limit.volts, "V"),
                            rated.limit.source
                        ),
                    )
                    .of(part)
                    .measured(volts, rated.limit.volts, "V", &rated.limit.source),
                );
            }
        }
    }

    for (index, supply) in board.supplies.clone().into_iter().enumerate() {
        let volts = board.volts(supply.vdd) - board.volts(supply.gnd);
        let part = &board.design.parts[supply.part].id;
        let net = board.net_name(supply.vdd);
        if volts > 1.01 * supply.max && board.audit.once(format!("supply-high:{index}")) {
            found.push(
                Finding::new(
                    now,
                    Severity::Error,
                    "supply-high",
                    format!(
                        "{net} reaches {volts:.6} V, {part} takes at most {:.6} V; {}",
                        supply.max, supply.source
                    ),
                )
                .of(part)
                .on(&net)
                .measured(volts, supply.max, "V", &supply.source),
            );
        }
        let low = now >= 50 * MS && volts > 0.3 * supply.min && volts < 0.99 * supply.min;
        if board
            .audit
            .persists(format!("supply-low:{index}"), low.then_some(volts), 5, now)
        {
            found.push(
                Finding::new(
                    now,
                    Severity::Error,
                    "supply-low",
                    format!(
                        "{net} only reaches {volts:.6} V, {part} needs {:.6} V; {}",
                        supply.min, supply.source
                    ),
                )
                .of(part)
                .on(&net)
                .measured(volts, supply.min, "V", &supply.source),
            );
        }
    }

    for (index, input) in board.logic.clone().into_iter().enumerate() {
        let supply = board.volts(input.vdd) - board.volts(input.gnd);
        if supply < 1.0 {
            board.audit.persists(format!("weak-level:{index}"), None, 3, now);
            continue;
        }
        let volts = board.volts(input.node) - board.volts(input.gnd);
        let (low, high) = match input.levels {
            Levels::Supply(low, high) => (low * supply, high * supply),
            Levels::Volts(low, high) => (low, high),
        };
        let wrong = (volts > low + 0.02 && volts < high - 0.02).then_some(volts);
        if board.audit.persists(format!("weak-level:{index}"), wrong, 3, now) {
            let part = &board.design.parts[input.part].id;
            let net = board.net_name(input.node);
            found.push(Finding::new(
                now,
                Severity::Warning,
                "weak-level",
                format!(
                    "input {} of {part} is at {volts:.6} V on {net}; the guaranteed input range ends at {low:.6} V low and {high:.6} V high; {}",
                    input.name, input.source
                ),
            )
            .of(part)
            .on(&net)
            .measured(volts, high, "V", &input.source));
        }
    }

    for (index, (part, node, volts, supply)) in board.chip_pins().into_iter().enumerate() {
        // Absolute maximum ratings of these chips: 0.3 V above their supply.
        let most = supply + 0.3;
        let wrong = (supply > 1.0 && volts > most + 0.05).then_some(1.0);
        if board.audit.persists(format!("pin-voltage:{index}"), wrong, 2, now) {
            let part = &board.design.parts[part].id;
            let net = board.net_name(node);
            found.push(Finding::new(
                now,
                Severity::Error,
                "pin-voltage",
                format!(
                    "{net} puts {volts:.2} V on a pin of {part}, the limit is {most:.2} V; absolute maximum ratings of the pin"
                ),
            )
            .of(part)
            .on(&net)
            .measured(volts, most, "V", "absolute maximum ratings of the pin"));
        }
    }

    if board.audit.rounds.is_multiple_of(10) {
        copper(board, now, &mut found);
    }
    board.findings.extend(found);
}

fn copper(board: &mut Board, now: Ps, found: &mut Vec<Finding>) {
    let Some(layout) = &board.design.copper else {
        return;
    };
    let mut into: BTreeMap<NodeId, BTreeMap<usize, f64>> = BTreeMap::new();
    for (element, definition) in board.elements.iter().enumerate() {
        let Some(part) = board.element_parts[element] else {
            continue;
        };
        // The pads of a module carry what its parts take.
        let part = board.design.parts[part].inside.unwrap_or(part);
        let nodes = definition.nodes();
        if nodes.len() != 2 {
            continue;
        }
        let amps = board.element_amps(element);
        for (side, &node) in nodes.iter().enumerate() {
            let Some(pin) = board.design.parts[part].pins.iter().position(|pin| pin.node == node) else {
                continue;
            };
            let Some(pad) = layout.pad(part, pin) else {
                continue;
            };
            let signed = if side == 0 { -amps } else { amps };
            *into.entry(node).or_default().entry(pad).or_default() += signed;
        }
    }

    let mut currents = vec![0.0; layout.tracks.len()];
    for pads in into.values() {
        let Some((&sink, _)) = pads.iter().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())) else {
            continue;
        };
        for (&from, &amps) in pads {
            if from == sink || amps.abs() < 1e-12 {
                continue;
            }
            if let Some(route) = layout.routes.get(&(from, sink)) {
                for &track in route {
                    currents[track] += amps.abs();
                }
            }
        }
    }

    for (index, track) in layout.tracks.iter().enumerate() {
        let rise = track_rise(currents[index], track.width, track.thickness, track.inner);
        if rise <= 20.0 {
            continue;
        }
        if !board.audit.told.insert(format!("track-current:{index}")) {
            continue;
        }
        let net = board.design.net_name(track.node);
        let severity = if rise > 60.0 {
            Severity::Error
        } else {
            Severity::Warning
        };
        found.push(Finding::new(
            now,
            severity,
            "track-current",
            format!(
                "the {:.2} mm track of {net} near {:.1}, {:.1} mm carries {}; its {:.4} mm thickness and {:.6} ohm resistance give about {rise:.1} K rise; IPC-2221B section 6.2, limit 20 K",
                track.width,
                track.x,
                track.y,
                unit(currents[index], "A"),
                track.thickness,
                track.resistance
            ),
        )
        .on(&net)
        .measured(rise, 20.0, "K", "IPC-2221B section 6.2"));
    }
}

#[cfg(test)]
mod tests {
    use super::track_rise;

    #[test]
    fn textbook_ten_mil_track() {
        assert!((track_rise(0.88, 0.254, 0.035, false) - 10.0).abs() < 1.0);
    }
}
