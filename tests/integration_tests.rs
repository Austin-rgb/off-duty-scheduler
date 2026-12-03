mod common;

use std::process::Command;

use common::*;
use workforce_scheduler::config;
use workforce_scheduler::exporters::{csv_export, excel_export};
use workforce_scheduler::history::HistoryStore;
use workforce_scheduler::models::{Roster, Shift};
use workforce_scheduler::validator;

const SAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/config.json");

#[test]
fn sample_config_parses_and_schedules() {
    let cfg = config::load(std::path::Path::new(SAMPLE)).unwrap();
    let r = solve(&cfg);
    assert_valid(&r);
    assert!(r.report.as_ref().unwrap().hard_constraints_satisfied);
}

#[test]
fn history_round_trip_duplicates_and_cross_month_profile() {
    let nov = config(2026, 11, vec![regular(1, "A", Shift::Day, 4), reliever(10, "R", 4), reliever(11, "S", 4)]);
    let dec = config(2026, 12, nov.workers.clone());
    let r = solve(&nov);
    let mut store = HistoryStore::open_in_memory().unwrap();
    store.save_schedule(&r, false).unwrap();
    assert!(store.save_schedule(&r, false).is_err(), "duplicate month must be rejected");
    store.save_schedule(&r, true).unwrap();
    assert_eq!(store.list_schedules().unwrap().len(), 1);
    let loaded = store.load_roster(2026, 11).unwrap().unwrap();
    assert_eq!(loaded.entries, r.entries);
    assert!(!store.worker_history(1).unwrap().is_empty());
    let profile = store.profile_for(&dec).unwrap();
    assert_eq!(profile.months_considered, 1);
    let r2 = solve_with(&dec, &profile);
    assert_valid(&r2);
    store.save_schedule(&r2, false).unwrap();
    assert_eq!(store.list_schedules().unwrap().len(), 2);
}

#[test]
fn roster_json_round_trip_and_exports_validate() {
    let cfg = config(2026, 12, vec![regular(1, "A", Shift::Day, 4), regular(2, "B", Shift::Night, 4), reliever(10, "R", 4)]);
    let r = solve(&cfg);
    let json = serde_json::to_string(&r).unwrap();
    let back: Roster = serde_json::from_str(&json).unwrap();
    assert!(validator::validate(&back.config, &back).valid);
    let dir = tempfile::tempdir().unwrap();
    let csvs = csv_export::export_csv(&back, dir.path()).unwrap();
    assert_eq!(csvs.len(), 4);
    let xlsx = dir.path().join("r.xlsx");
    excel_export::export_excel(&back, &xlsx).unwrap();
    assert!(std::fs::metadata(&xlsx).unwrap().len() > 0);
    for p in csvs {
        assert!(std::fs::metadata(p).unwrap().len() > 0);
    }
}

#[test]
fn cli_end_to_end() {
    let exe = env!("CARGO_BIN_EXE_workforce-scheduler");
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let db = dir.path().join("t.db");
    let run = |args: &[&str]| Command::new(exe).args(args).output().unwrap();
    let (o, d) = (out.to_str().unwrap(), db.to_str().unwrap());

    let g = run(&["generate", "--config", SAMPLE, "-o", o, "--db", d, "--export", "both"]);
    assert!(g.status.success(), "{}", String::from_utf8_lossy(&g.stderr));
    let again = run(&["generate", "--config", SAMPLE, "-o", o, "--db", d]);
    assert!(!again.status.success(), "second run must need --replace");

    let json = out.join("roster_2026_12.json");
    assert!(run(&["validate", "--file", json.to_str().unwrap()]).status.success());
    assert!(run(&["export", "--month", "12", "--year", "2026", "--format", "excel", "-o", o, "--db", d]).status.success());
    assert!(run(&["history", "--worker", "1", "--db", d]).status.success());
    assert!(run(&["diagnostics", "--month", "12", "--year", "2026", "--db", d]).status.success());
}
