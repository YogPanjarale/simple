use silicon::time::{Clock, Deadlines, MS, SEC, US};

#[test]
fn cycle_boundaries_preserve_subpicosecond_values() {
    let clock = Clock::new(3);
    assert_eq!(clock.at_or_after(1), 1);
    assert_eq!(clock.at_or_after(2), 1);
    assert_eq!(clock.at_or_after(3), 1);
    assert_eq!(clock.at_or_after(4), 1);
    assert_eq!(clock.before(1), Some(0));
    assert_eq!(clock.before(2), Some(0));
    assert_eq!(clock.before(3), Some(0));
    assert_eq!(clock.before(4), Some(0));
    assert_eq!(clock.at_or_after(SEC / 3), 1);
    assert_eq!(clock.before(SEC / 3), Some(0));
    assert_eq!(clock.before(0), None);
}

#[test]
fn cycle_times_round_down_and_agree_with_both_directions() {
    let rates = [(1, 1), (3, 1), (48_000_000, 1), (133_000_000, 1), (240_000_000, 1)];
    for (numerator, denominator) in rates {
        let clock = Clock::from_ratio(numerator, denominator);
        let after_an_hour = clock.at_or_after(3600 * SEC);
        for cycle in [0, 1, 2, after_an_hour] {
            let at = clock.time(cycle);
            assert_eq!(clock.at_or_after(at), cycle);
            assert_eq!(clock.before(at), cycle.checked_sub(1));
            assert_eq!(clock.before(at + 1), Some(cycle));
        }
    }
    assert_eq!(Clock::new(3).time(1), 333_333_333_333);
}

#[test]
fn rational_clock_rates_keep_their_fraction() {
    let numerator = 32_768_u64 * 1465;
    let clock = Clock::from_ratio(numerator, 3);
    let cycle = 1_000_000;
    let dividend = cycle as u128 * SEC as u128 * 3;
    let expected = (dividend / numerator as u128) as u64;
    assert_eq!(clock.time(cycle), expected);
    assert_eq!(clock.at_or_after(expected), cycle);
    assert_eq!(clock.before(expected), Some(cycle - 1));
}

#[test]
fn units_are_exact_picoseconds() {
    assert_eq!(US, 1_000_000);
    assert_eq!(MS, 1_000_000_000);
    assert_eq!(SEC, 1_000_000_000_000);
}

#[test]
fn one_deadline_slot_per_source_is_replaced() {
    let mut deadlines = Deadlines::default();
    deadlines.arm(7, 30);
    deadlines.arm(2, 20);
    deadlines.arm(7, 10);
    assert_eq!(deadlines.next(), Some((7, 10)));
    deadlines.arm(2, 5);
    assert_eq!(deadlines.take(), Some((2, 5)));
    assert_eq!(deadlines.take(), Some((7, 10)));
    assert_eq!(deadlines.take(), None);
}
