#![allow(dead_code)]

use std::collections::BTreeMap;

use chrono::NaiveDate;

use workforce_scheduler::config::{Config, Optimization, OptimizerKind, Settings, WorkerConfig};
use workforce_scheduler::fairness;
use workforce_scheduler::history::HistoryProfile;
use workforce_scheduler::models::{
    OffPattern, RelieverSummary, Roster, Shift, Status, WorkerId, WorkerKind, WorkerSummary,
};
use workforce_scheduler::scheduler::{generate, InfeasibilityReport, Outcome};
use workforce_scheduler::validator;

pub fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

pub fn config(year: i32, month: u32, workers: Vec<WorkerConfig>) -> Config {
    Config {
        month,
        year,
        // Existing tests exercise the MILP model; heuristic_tests.rs covers the default planner.
        settings: Settings {
            optimizer: OptimizerKind::Milp,
            ..Settings::default()
        },
        workers,
        optimization: Optimization::default(),
    }
}

pub fn regular(id: WorkerId, name: &str, shift: Shift, requested: u32) -> WorkerConfig {
    WorkerConfig {
        id,
        name: name.to_string(),
        kind: WorkerKind::Regular,
        default_shift: Some(shift),
        requested_off_days: Some(requested),
        off_pattern: OffPattern::None,
        mandatory_off_dates: vec![],
        unavailable_dates: vec![],
        shift_overrides: BTreeMap::new(),
    }
}

pub fn reliever(id: WorkerId, name: &str, requested: u32) -> WorkerConfig {
    WorkerConfig {
        id,
        name: name.to_string(),
        kind: WorkerKind::Reliever,
        default_shift: None,
        requested_off_days: Some(requested),
        off_pattern: OffPattern::None,
        mandatory_off_dates: vec![],
        unavailable_dates: vec![],
        shift_overrides: BTreeMap::new(),
    }
}

pub fn solve(cfg: &Config) -> Roster {
    solve_with(cfg, &HistoryProfile::default())
}

pub fn solve_with(cfg: &Config, history: &HistoryProfile) -> Roster {
    match generate(cfg, history, None).expect("generate failed") {
        Outcome::Scheduled(r) => *r,
        Outcome::Infeasible(r) => panic!("unexpectedly infeasible:\n{r}"),
    }
}

pub fn infeasible(cfg: &Config) -> InfeasibilityReport {
    match generate(cfg, &HistoryProfile::default(), None).expect("generate failed") {
        Outcome::Infeasible(r) => r,
        Outcome::Scheduled(_) => panic!("expected an infeasibility report"),
    }
}

pub fn assert_valid(roster: &Roster) {
    let report = validator::validate(&roster.config, roster);
    assert!(report.valid, "validator found violations: {:#?}", report.violations);
}

pub fn status(roster: &Roster, d: NaiveDate, id: WorkerId) -> Status {
    roster
        .entries
        .iter()
        .find(|e| e.date == d && e.worker_id == id)
        .map(|e| e.status)
        .expect("entry not found")
}

pub fn set_status(roster: &mut Roster, d: NaiveDate, id: WorkerId, st: Status) {
    let e = roster
        .entries
        .iter_mut()
        .find(|e| e.date == d && e.worker_id == id)
        .expect("entry not found");
    e.status = st;
}

pub fn worker_summary(roster: &Roster, id: WorkerId) -> WorkerSummary {
    let (workers, _) = fairness::summarize(&roster.config, roster);
    workers.into_iter().find(|w| w.id == id).expect("worker")
}

pub fn reliever_summary(roster: &Roster, id: WorkerId) -> RelieverSummary {
    let (_, relievers) = fairness::summarize(&roster.config, roster);
    relievers.into_iter().find(|w| w.id == id).expect("reliever")
}

pub fn off_dates(roster: &Roster, id: WorkerId) -> Vec<NaiveDate> {
    let mut v: Vec<NaiveDate> = roster
        .entries
        .iter()
        .filter(|e| e.worker_id == id && e.status == Status::Off)
        .map(|e| e.date)
        .collect();
    v.sort();
    v
}

pub fn relief_shifts(roster: &Roster) -> Vec<Shift> {
    roster
        .entries
        .iter()
        .filter_map(|e| match e.status {
            Status::Relief { shift, .. } => Some(shift),
            _ => None,
        })
        .collect()
}
