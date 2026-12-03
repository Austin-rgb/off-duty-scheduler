mod common;

use common::*;
use workforce_scheduler::config::month_dates;
use workforce_scheduler::models::{OffPattern, Shift, Status};
use workforce_scheduler::scheduler::{generate, Outcome};
use workforce_scheduler::history::HistoryProfile;

#[test]
fn one_day_worker_and_one_reliever() {
    let cfg = config(2026, 12, vec![regular(1, "John", Shift::Day, 4), reliever(2, "David", 4)]);
    let r = solve(&cfg);
    assert_valid(&r);
    assert_eq!(worker_summary(&r, 1).actual_off, 4);
    assert_eq!(worker_summary(&r, 2).actual_off, 4);
    // Every John off day is covered by David on the day shift.
    for d in off_dates(&r, 1) {
        assert_eq!(status(&r, d, 2), Status::Relief { shift: Shift::Day, covers: 1 });
    }
}

#[test]
fn multiple_day_workers_and_relievers() {
    let mut workers: Vec<_> = (1..=3).map(|i| regular(i, &format!("W{i}"), Shift::Day, 4)).collect();
    workers.push(reliever(10, "R1", 4));
    workers.push(reliever(11, "R2", 4));
    let r = solve(&config(2026, 12, workers));
    assert_valid(&r);
    for id in 1..=3 {
        assert_eq!(worker_summary(&r, id).actual_off, 4);
    }
    for id in 10..=11 {
        assert_eq!(worker_summary(&r, id).actual_off, 4);
    }
}

#[test]
fn night_shift_workers_are_covered_on_night_shift() {
    let cfg = config(
        2026,
        12,
        vec![
            regular(1, "Mary", Shift::Night, 4),
            regular(2, "Ngozi", Shift::Night, 4),
            reliever(10, "David", 4),
            reliever(11, "Sarah", 4),
        ],
    );
    let r = solve(&cfg);
    assert_valid(&r);
    let shifts = relief_shifts(&r);
    assert!(!shifts.is_empty());
    assert!(shifts.iter().all(|s| *s == Shift::Night));
}

#[test]
fn mixed_day_and_night_assignments() {
    let cfg = config(
        2026,
        12,
        vec![
            regular(1, "A", Shift::Day, 4),
            regular(2, "B", Shift::Day, 4),
            regular(3, "C", Shift::Night, 4),
            regular(4, "D", Shift::Night, 4),
            reliever(10, "R1", 4),
            reliever(11, "R2", 4),
        ],
    );
    let r = solve(&cfg);
    assert_valid(&r);
    let day = relief_shifts(&r).iter().filter(|s| **s == Shift::Day).count();
    let night = relief_shifts(&r).iter().filter(|s| **s == Shift::Night).count();
    assert_eq!(day, 8);
    assert_eq!(night, 8);
}

#[test]
fn insufficient_relievers_reduce_flexible_off_days_fairly() {
    // 8 workers x 4 requested = 32 off days, but one reliever (who also needs
    // 4 rest days) can cover at most 27 dates.
    let mut workers: Vec<_> = (1..=8).map(|i| regular(i, &format!("W{i}"), Shift::Day, 4)).collect();
    workers.push(reliever(100, "Solo", 4));
    let r = solve(&config(2026, 12, workers));
    assert_valid(&r);
    let offs: Vec<u32> = (1..=8).map(|i| worker_summary(&r, i).actual_off).collect();
    assert_eq!(offs.iter().sum::<u32>(), 27, "offs: {offs:?}");
    assert!(offs.iter().all(|o| *o == 3 || *o == 4), "reductions must be spread: {offs:?}");
    assert_eq!(worker_summary(&r, 100).actual_off, 4);
    let rep = r.report.as_ref().unwrap();
    assert_eq!(rep.fairness.unmet_regular_off_days, 5);
    assert!(!rep.unfulfilled_requests.is_empty());
    assert!(!rep.reliever_shortages.is_empty());
}

#[test]
fn relievers_receive_their_own_off_days_and_never_work_them() {
    let cfg = config(
        2026,
        12,
        vec![
            regular(1, "A", Shift::Day, 4),
            regular(2, "B", Shift::Night, 4),
            reliever(10, "R1", 4),
            reliever(11, "R2", 3),
        ],
    );
    let r = solve(&cfg);
    assert_valid(&r);
    assert_eq!(reliever_summary(&r, 10).off_days, 4);
    assert_eq!(reliever_summary(&r, 11).off_days, 3);
    for d in off_dates(&r, 10) {
        assert_eq!(status(&r, d, 10), Status::Off);
    }
}

#[test]
fn reliever_covers_consecutive_days() {
    let mut a = regular(1, "A", Shift::Day, 4);
    let mut b = regular(2, "B", Shift::Day, 4);
    a.off_pattern = OffPattern::Consecutive;
    b.off_pattern = OffPattern::Consecutive;
    let r = solve(&config(2026, 12, vec![a, b, reliever(10, "Solo", 4)]));
    assert_valid(&r);
    assert_eq!(reliever_summary(&r, 10).total_relief, 8);
    let dates = month_dates(2026, 12).unwrap();
    let consecutive = dates.windows(2).any(|w| {
        matches!(status(&r, w[0], 10), Status::Relief { .. }) && matches!(status(&r, w[1], 10), Status::Relief { .. })
    });
    assert!(consecutive, "reliever should work back-to-back relief days");
}

#[test]
fn regular_worker_can_change_shift_on_configured_dates() {
    let mut w = regular(1, "Flex", Shift::Day, 2);
    w.shift_overrides.insert("2026-12-10".to_string(), Shift::Night);
    let r = solve(&config(2026, 12, vec![w, reliever(10, "R", 4)]));
    assert_valid(&r);
    let d = date(2026, 12, 10);
    match status(&r, d, 1) {
        Status::Work { shift } => assert_eq!(shift, Shift::Night),
        Status::Off => assert!(r.entries.iter().any(|e| {
            e.date == d && matches!(e.status, Status::Relief { shift: Shift::Night, covers: 1 })
        })),
        other => panic!("unexpected status {other:?}"),
    }
    let other_day = date(2026, 12, 11);
    if let Status::Work { shift } = status(&r, other_day, 1) {
        assert_eq!(shift, Shift::Day);
    }
}

#[test]
fn leap_and_non_leap_februaries() {
    for (year, days) in [(2024, 29usize), (2026, 28), (2100, 28)] {
        let cfg = config(year, 2, vec![regular(1, "A", Shift::Day, 2), reliever(2, "B", 2)]);
        let r = solve(&cfg);
        assert_valid(&r);
        assert_eq!(r.entries.len(), days * 2, "year {year}");
    }
}

#[test]
fn thirty_and_thirty_one_day_months() {
    for (month, days) in [(4u32, 30usize), (12, 31), (6, 30), (1, 31)] {
        let cfg = config(2026, month, vec![regular(1, "A", Shift::Night, 4), reliever(2, "B", 4)]);
        let r = solve(&cfg);
        assert_valid(&r);
        assert_eq!(r.entries.len(), days * 2, "month {month}");
    }
}

#[test]
fn zero_relievers_means_no_flexible_off_days() {
    let cfg = config(2026, 12, vec![regular(1, "A", Shift::Day, 4), regular(2, "B", Shift::Night, 4)]);
    let r = solve(&cfg);
    assert_valid(&r);
    assert_eq!(worker_summary(&r, 1).actual_off, 0);
    assert_eq!(worker_summary(&r, 2).actual_off, 0);
    let rep = r.report.as_ref().unwrap();
    assert_eq!(rep.unfulfilled_requests.len(), 2);
}

#[test]
fn zero_regular_workers_relievers_still_get_their_off_days() {
    let cfg = config(2026, 12, vec![reliever(1, "A", 4), reliever(2, "B", 3)]);
    let r = solve(&cfg);
    assert_valid(&r);
    assert_eq!(reliever_summary(&r, 1).off_days, 4);
    assert_eq!(reliever_summary(&r, 2).off_days, 3);
    assert!(relief_shifts(&r).is_empty());
}

#[test]
fn same_seed_gives_identical_rosters() {
    let cfg = config(
        2026,
        12,
        vec![
            regular(1, "A", Shift::Day, 4),
            regular(2, "B", Shift::Night, 4),
            reliever(10, "R1", 4),
            reliever(11, "R2", 4),
        ],
    );
    let run = |seed| match generate(&cfg, &HistoryProfile::default(), Some(seed)).unwrap() {
        Outcome::Scheduled(r) => r.entries,
        Outcome::Infeasible(r) => panic!("{r}"),
    };
    assert_eq!(run(7), run(7));
}
