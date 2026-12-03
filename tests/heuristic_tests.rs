//! Tests for the default constructive planner (no solver involved).

mod common;

use common::*;
use workforce_scheduler::config::{Config, OptimizerKind, WorkerConfig};
use workforce_scheduler::models::{OffPattern, Shift, Status};

fn hconfig(year: i32, month: u32, workers: Vec<WorkerConfig>) -> Config {
    let mut c = config(year, month, workers);
    c.settings.optimizer = OptimizerKind::Heuristic;
    c
}

#[test]
fn heuristic_is_the_default_optimizer() {
    assert_eq!(
        workforce_scheduler::config::Settings::default().optimizer,
        OptimizerKind::Heuristic
    );
}

#[test]
fn one_worker_one_reliever_gets_all_days() {
    let r = solve(&hconfig(2026, 12, vec![regular(1, "John", Shift::Day, 4), reliever(2, "David", 4)]));
    assert_valid(&r);
    assert_eq!(worker_summary(&r, 1).actual_off, 4);
    assert_eq!(worker_summary(&r, 2).actual_off, 4);
    assert_eq!(r.report.as_ref().unwrap().solver.backend, "heuristic");
}

#[test]
fn shortage_is_shared_fairly() {
    let mut ws: Vec<_> = (1..=8).map(|i| regular(i, &format!("W{i}"), Shift::Day, 4)).collect();
    ws.push(reliever(100, "Solo", 4));
    let r = solve(&hconfig(2026, 12, ws));
    assert_valid(&r);
    let offs: Vec<u32> = (1..=8).map(|i| worker_summary(&r, i).actual_off).collect();
    assert_eq!(offs.iter().sum::<u32>(), 27, "{offs:?}");
    assert!(offs.iter().all(|o| *o == 3 || *o == 4), "{offs:?}");
    assert_eq!(worker_summary(&r, 100).actual_off, 4);
}

#[test]
fn previously_shorted_workers_are_served_first() {
    use std::collections::HashMap;
    let mut ws: Vec<_> = (1..=8).map(|i| regular(i, &format!("W{i}"), Shift::Day, 4)).collect();
    ws.push(reliever(100, "Solo", 4));
    // Workers 6..8 were shorted before, so they must be the ones who get 4 days.
    let mut h = workforce_scheduler::history::HistoryProfile::default();
    h.unfulfilled_regular = HashMap::from([(6, 3), (7, 3), (8, 3)]);
    let r = solve_with(&hconfig(2026, 12, ws), &h);
    assert_valid(&r);
    for id in 6..=8 {
        assert_eq!(worker_summary(&r, id).actual_off, 4, "worker {id}");
    }
}

#[test]
fn mandatory_dates_are_kept_and_covered() {
    let mut a = regular(1, "A", Shift::Day, 4);
    a.mandatory_off_dates = vec![date(2026, 12, 5), date(2026, 12, 6)];
    let mut b = regular(2, "B", Shift::Night, 4);
    b.mandatory_off_dates = vec![date(2026, 12, 6)];
    let mut rel = reliever(10, "R1", 4);
    rel.mandatory_off_dates = vec![date(2026, 12, 5)];
    let r = solve(&hconfig(2026, 12, vec![a, b, rel, reliever(11, "R2", 4)]));
    assert_valid(&r);
    assert_eq!(status(&r, date(2026, 12, 5), 1), Status::Off);
    assert_eq!(status(&r, date(2026, 12, 6), 2), Status::Off);
    assert_eq!(status(&r, date(2026, 12, 5), 10), Status::Off);
}

#[test]
fn consecutive_pattern_forms_one_block() {
    let mut w = regular(1, "A", Shift::Day, 4);
    w.off_pattern = OffPattern::Consecutive;
    let r = solve(&hconfig(2026, 12, vec![w, reliever(10, "R1", 4), reliever(11, "R2", 4)]));
    assert_valid(&r);
    let offs = off_dates(&r, 1);
    assert_eq!(offs.len(), 4);
    assert_eq!((offs[3] - offs[0]).num_days(), 3, "{offs:?}");
}

#[test]
fn distributed_pattern_spreads_off_days() {
    let mut w = regular(1, "A", Shift::Day, 4);
    w.off_pattern = OffPattern::Distributed;
    let r = solve(&hconfig(2026, 12, vec![w, reliever(10, "R1", 4), reliever(11, "R2", 4)]));
    assert_valid(&r);
    let offs = off_dates(&r, 1);
    assert_eq!(offs.len(), 4);
    for pair in offs.windows(2) {
        assert!((pair[1] - pair[0]).num_days() >= 7, "{offs:?}");
    }
}

#[test]
fn single_reliever_avoids_shift_switching() {
    let cfg = hconfig(
        2026,
        12,
        vec![regular(1, "Day", Shift::Day, 4), regular(2, "Night", Shift::Night, 4), reliever(3, "Solo", 4)],
    );
    let r = solve(&cfg);
    assert_valid(&r);
    assert_eq!(reliever_summary(&r, 3).shift_switches, 0);
    assert_eq!(reliever_summary(&r, 3).total_relief, 8);
}

#[test]
fn relief_load_is_balanced_and_history_breaks_ties() {
    let ws = vec![regular(1, "A", Shift::Day, 3), reliever(10, "Heavy", 4), reliever(11, "Light", 4)];
    let mut h = workforce_scheduler::history::HistoryProfile::default();
    h.relief_load = std::collections::HashMap::from([(10, 30), (11, 0)]);
    let r = solve_with(&hconfig(2026, 12, ws), &h);
    assert_valid(&r);
    assert_eq!(reliever_summary(&r, 11).total_relief, 2);
    assert_eq!(reliever_summary(&r, 10).total_relief, 1);
}

#[test]
fn zero_relievers_and_zero_regulars() {
    let r = solve(&hconfig(2026, 12, vec![regular(1, "A", Shift::Day, 4)]));
    assert_valid(&r);
    assert_eq!(worker_summary(&r, 1).actual_off, 0);
    let r = solve(&hconfig(2026, 12, vec![reliever(1, "A", 4), reliever(2, "B", 3)]));
    assert_valid(&r);
    assert_eq!(reliever_summary(&r, 1).off_days, 4);
    assert_eq!(reliever_summary(&r, 2).off_days, 3);
}

#[test]
fn larger_roster_is_valid_and_deterministic_with_seed() {
    let mut ws: Vec<_> = (1..=12)
        .map(|i| regular(i, &format!("W{i}"), if i % 2 == 0 { Shift::Night } else { Shift::Day }, 4))
        .collect();
    ws.extend((100..105).map(|i| reliever(i, &format!("R{i}"), 4)));
    let mut cfg = hconfig(2026, 12, ws);
    cfg.settings.random_seed = Some(11);
    let a = solve(&cfg);
    let b = solve(&cfg);
    assert_valid(&a);
    assert_eq!(a.entries, b.entries);
}
