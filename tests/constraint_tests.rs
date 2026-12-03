mod common;

use common::*;
use workforce_scheduler::config::{self, month_dates};
use workforce_scheduler::constraints::Problem;
use workforce_scheduler::models::{ConflictKind, Shift, Status};
use workforce_scheduler::validator::{validate, ViolationKind};

fn base() -> workforce_scheduler::models::Roster {
    let mut john = regular(1, "John", Shift::Day, 4);
    john.mandatory_off_dates = vec![date(2026, 12, 5)];
    let mut rel = reliever(11, "Sarah", 4);
    rel.mandatory_off_dates = vec![date(2026, 12, 3)];
    solve(&config(2026, 12, vec![john, regular(2, "Mary", Shift::Night, 4), reliever(10, "David", 4), rel]))
}

#[test]
fn mandatory_date_is_honoured_and_covered() {
    let r = base();
    assert_valid(&r);
    assert_eq!(status(&r, date(2026, 12, 5), 1), Status::Off);
    assert_eq!(status(&r, date(2026, 12, 3), 11), Status::Off);
}

#[test]
fn multiple_mandatory_dates_are_all_honoured() {
    let mut w = regular(1, "John", Shift::Day, 4);
    w.mandatory_off_dates = vec![date(2026, 12, 5), date(2026, 12, 6), date(2026, 12, 20)];
    let r = solve(&config(2026, 12, vec![w, reliever(2, "D", 4)]));
    assert_valid(&r);
    for d in [5, 6, 20] {
        assert_eq!(status(&r, date(2026, 12, d), 1), Status::Off);
    }
}

#[test]
fn no_solution_when_two_mandatory_off_share_one_reliever() {
    let mut a = regular(1, "A", Shift::Day, 4);
    let mut b = regular(2, "B", Shift::Night, 4);
    a.mandatory_off_dates = vec![date(2026, 12, 5)];
    b.mandatory_off_dates = vec![date(2026, 12, 5)];
    let rep = infeasible(&config(2026, 12, vec![a, b, reliever(3, "R", 4)]));
    assert_eq!(rep.conflicts.len(), 1);
    assert_eq!(rep.conflicts[0].kind, ConflictKind::RelieverCapacity);
    assert_eq!(rep.conflicts[0].date, Some(date(2026, 12, 5)));
}

#[test]
fn mandatory_requests_exceeding_relief_capacity_are_reported_not_moved() {
    let mut ws: Vec<_> = (1..=3).map(|i| regular(i, &format!("W{i}"), Shift::Day, 4)).collect();
    for w in ws.iter_mut() {
        w.mandatory_off_dates = vec![date(2026, 12, 24)];
    }
    ws.push(reliever(10, "R1", 4));
    ws.push(reliever(11, "R2", 4));
    let rep = infeasible(&config(2026, 12, ws));
    assert!(rep.conflicts.iter().any(|c| c.kind == ConflictKind::RelieverCapacity));
    assert_eq!(rep.conflicts[0].worker_ids.len(), 3);
}

#[test]
fn reliever_unavailability_reduces_capacity() {
    let mut a = regular(1, "A", Shift::Day, 4);
    a.mandatory_off_dates = vec![date(2026, 12, 5)];
    let mut r = reliever(2, "R", 4);
    r.unavailable_dates = vec![date(2026, 12, 5)];
    let rep = infeasible(&config(2026, 12, vec![a, r]));
    assert_eq!(rep.conflicts[0].kind, ConflictKind::RelieverCapacity);
}

#[test]
fn too_many_mandatory_dates_exceed_monthly_max() {
    let mut a = regular(1, "A", Shift::Day, 4);
    a.mandatory_off_dates = (1..=5).map(|d| date(2026, 12, d)).collect();
    let rep = infeasible(&config(2026, 12, vec![a, reliever(2, "R", 4)]));
    assert!(rep.conflicts.iter().any(|c| c.kind == ConflictKind::MandatoryExceedsMax));
}

#[test]
fn mandatory_with_zero_relievers_is_infeasible() {
    let mut a = regular(1, "A", Shift::Day, 4);
    a.mandatory_off_dates = vec![date(2026, 12, 5)];
    infeasible(&config(2026, 12, vec![a]));
}

#[test]
fn min_staffing_violations_are_reported() {
    let mut cfg = config(2026, 12, vec![regular(1, "A", Shift::Day, 0), reliever(2, "R", 0)]);
    cfg.settings.min_staff_per_shift.day = 2;
    let rep = infeasible(&cfg);
    assert!(rep.conflicts.iter().all(|c| c.kind == ConflictKind::InsufficientStaffing));
}

#[test]
fn validator_detects_missing_relief() {
    let mut r = base();
    let d = date(2026, 12, 5);
    let rel = r.entries.iter().find(|e| e.date == d && matches!(e.status, Status::Relief { covers: 1, .. })).unwrap().worker_id;
    set_status(&mut r, d, rel, Status::Standby);
    assert!(validate(&r.config, &r).has(ViolationKind::MissingRelief));
}

#[test]
fn validator_detects_double_coverage_and_double_booking() {
    let mut r = base();
    let d = date(2026, 12, 5);
    let covering = r.entries.iter().find(|e| e.date == d && matches!(e.status, Status::Relief { covers: 1, .. })).unwrap().clone();
    // second reliever also covers John
    let other = if covering.worker_id == 10 { 11 } else { 10 };
    set_status(&mut r, d, other, Status::Relief { shift: Shift::Day, covers: 1 });
    assert!(validate(&r.config, &r).has(ViolationKind::DoubleCoverage));
    // same reliever listed twice, covering two workers
    let mut r2 = base();
    let mut extra = covering.clone();
    extra.status = Status::Relief { shift: Shift::Night, covers: 2 };
    r2.entries.push(extra);
    assert!(validate(&r2.config, &r2).has(ViolationKind::DoubleBookedReliever));
}

#[test]
fn validator_detects_mandatory_and_availability_violations() {
    let mut r = base();
    set_status(&mut r, date(2026, 12, 5), 1, Status::Work { shift: Shift::Day });
    assert!(validate(&r.config, &r).has(ViolationKind::MandatoryOffViolation));
    let mut r = base();
    set_status(&mut r, date(2026, 12, 3), 11, Status::Standby);
    assert!(validate(&r.config, &r).has(ViolationKind::MandatoryOffViolation));
}

#[test]
fn validator_detects_wrong_shift_missing_entry_and_excess_off_days() {
    let mut r = base();
    set_status(&mut r, date(2026, 12, 8), 2, Status::Work { shift: Shift::Day });
    assert!(validate(&r.config, &r).has(ViolationKind::InvalidShift));

    let mut r = base();
    r.entries.retain(|e| !(e.date == date(2026, 12, 9) && e.worker_id == 2));
    assert!(validate(&r.config, &r).has(ViolationKind::MissingEntry));

    let mut r = base();
    for d in 10..=16 {
        set_status(&mut r, date(2026, 12, d), 2, Status::Off);
    }
    let rep = validate(&r.config, &r);
    assert!(rep.has(ViolationKind::ExceedsMaxOff));
    assert!(rep.has(ViolationKind::MissingRelief));
}

#[test]
fn validator_detects_work_status_for_reliever_and_unknown_worker() {
    let mut r = base();
    set_status(&mut r, date(2026, 12, 8), 10, Status::Work { shift: Shift::Day });
    assert!(validate(&r.config, &r).has(ViolationKind::InvalidStatus));
    let mut r = base();
    let mut e = r.entries[0].clone();
    e.worker_id = 999;
    r.entries.push(e);
    assert!(validate(&r.config, &r).has(ViolationKind::UnknownWorker));
}

#[test]
fn config_validation_reports_all_problems() {
    let mut a = regular(1, "A", Shift::Day, 9);
    a.mandatory_off_dates = vec![date(2026, 11, 30)];
    a.default_shift = None;
    let b = reliever(1, "B", 4);
    let cfg = config(2026, 12, vec![a, b]);
    let err = config::validate(&cfg).unwrap_err().to_string();
    assert!(err.contains("duplicate worker id"));
    assert!(err.contains("default_shift"));
    assert!(err.contains("requested_off_days"));
    assert!(err.contains("outside"));
    assert!(config::validate(&config(2026, 13, vec![reliever(1, "B", 0)])).is_err());
}

#[test]
fn problem_resolves_shifts_and_forced_days_without_hardcoded_month_lengths() {
    let mut w = regular(1, "A", Shift::Day, 2);
    w.shift_overrides.insert("2024-02-29".into(), Shift::Night);
    w.unavailable_dates = vec![date(2024, 2, 10)];
    let p = Problem::from_config(&config(2024, 2, vec![w, reliever(2, "R", 1)])).unwrap();
    assert_eq!(p.dates.len(), month_dates(2024, 2).unwrap().len());
    assert_eq!(p.dates.len(), 29);
    assert_eq!(p.regulars[0].shifts[28], Shift::Night);
    assert!(p.regulars[0].forced_off[9]);
}
