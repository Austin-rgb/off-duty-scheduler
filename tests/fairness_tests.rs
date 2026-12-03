mod common;

use std::collections::HashMap;

use common::*;
use workforce_scheduler::history::HistoryProfile;
use workforce_scheduler::models::{OffPattern, Shift};

#[test]
fn equal_off_allocation_when_capacity_allows() {
    let mut ws: Vec<_> = (1..=3).map(|i| regular(i, &format!("D{i}"), Shift::Day, 4)).collect();
    ws.extend((4..=5).map(|i| regular(i, &format!("N{i}"), Shift::Night, 4)));
    ws.push(reliever(10, "R1", 4));
    ws.push(reliever(11, "R2", 4));
    let r = solve(&config(2026, 12, ws));
    assert_valid(&r);
    for id in 1..=5 {
        assert_eq!(worker_summary(&r, id).actual_off, 4);
    }
    assert!((r.report.unwrap().fairness.regular_off_jain_index - 1.0).abs() < 1e-9);
}

#[test]
fn unequal_individual_requests_are_honoured() {
    let reqs = [4u32, 2, 3, 1, 0];
    let mut ws: Vec<_> = reqs
        .iter()
        .enumerate()
        .map(|(i, q)| regular(i as u32 + 1, &format!("W{i}"), Shift::Day, *q))
        .collect();
    ws.push(reliever(10, "R1", 4));
    ws.push(reliever(11, "R2", 4));
    let r = solve(&config(2026, 12, ws));
    assert_valid(&r);
    for (i, q) in reqs.iter().enumerate() {
        assert_eq!(worker_summary(&r, i as u32 + 1).actual_off, *q);
    }
}

#[test]
fn consecutive_pattern_forms_one_block() {
    let mut w = regular(1, "A", Shift::Day, 4);
    w.off_pattern = OffPattern::Consecutive;
    let r = solve(&config(2026, 12, vec![w, reliever(10, "R1", 4), reliever(11, "R2", 4)]));
    assert_valid(&r);
    let offs = off_dates(&r, 1);
    assert_eq!(offs.len(), 4);
    assert_eq!((offs[3] - offs[0]).num_days(), 3, "{offs:?}");
}

#[test]
fn distributed_pattern_spreads_off_days() {
    let mut w = regular(1, "A", Shift::Day, 4);
    w.off_pattern = OffPattern::Distributed;
    let r = solve(&config(2026, 12, vec![w, reliever(10, "R1", 4), reliever(11, "R2", 4)]));
    assert_valid(&r);
    let offs = off_dates(&r, 1);
    assert_eq!(offs.len(), 4);
    for pair in offs.windows(2) {
        assert!((pair[1] - pair[0]).num_days() >= 7, "{offs:?}");
    }
}

#[test]
fn reliever_shift_continuity_avoids_switching() {
    let cfg = config(
        2026,
        12,
        vec![regular(1, "Day", Shift::Day, 4), regular(2, "Night", Shift::Night, 4), reliever(3, "Solo", 4)],
    );
    let r = solve(&cfg);
    assert_valid(&r);
    assert_eq!(reliever_summary(&r, 3).shift_switches, 0);
}

#[test]
fn relief_workload_is_balanced() {
    let mut ws: Vec<_> = (1..=4).map(|i| regular(i, &format!("W{i}"), Shift::Day, 4)).collect();
    ws.push(reliever(10, "R1", 4));
    ws.push(reliever(11, "R2", 4));
    let r = solve(&config(2026, 12, ws));
    let a = reliever_summary(&r, 10).total_relief as i32;
    let b = reliever_summary(&r, 11).total_relief as i32;
    assert!((a - b).abs() <= 1, "{a} vs {b}");
}

#[test]
fn history_moves_extra_relief_to_the_lighter_reliever() {
    let ws = vec![regular(1, "A", Shift::Day, 3), reliever(10, "Heavy", 4), reliever(11, "Light", 4)];
    let mut h = HistoryProfile::default();
    h.relief_load = HashMap::from([(10, 30), (11, 0)]);
    let r = solve_with(&config(2026, 12, ws), &h);
    assert_valid(&r);
    assert_eq!(reliever_summary(&r, 11).total_relief, 2);
    assert_eq!(reliever_summary(&r, 10).total_relief, 1);
}

#[test]
fn history_protects_workers_who_were_shorted_before() {
    let mut ws: Vec<_> = (1..=8).map(|i| regular(i, &format!("W{i}"), Shift::Day, 4)).collect();
    ws.push(reliever(100, "Solo", 4));
    let mut h = HistoryProfile::default();
    for id in 1..=3 {
        h.unfulfilled_regular.insert(id, 8);
    }
    let r = solve_with(&config(2026, 12, ws), &h);
    assert_valid(&r);
    for id in 1..=3 {
        assert_eq!(worker_summary(&r, id).actual_off, 4, "worker {id}");
    }
}
