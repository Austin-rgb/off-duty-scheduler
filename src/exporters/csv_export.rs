//! CSV export: one file per report section, written next to each other.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::exporters::{dates_text, report_rows, slots_text};
use crate::fairness;
use crate::models::{Roster, WorkerKind};

/// Writes `roster_*.csv`, `worker_summary_*.csv`, `reliever_summary_*.csv` and
/// `report_*.csv` into `dir` and returns their paths.
pub fn export_csv(roster: &Roster, dir: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let stem = format!("{:04}_{:02}", roster.year, roster.month);
    let mut paths = Vec::new();

    let path = dir.join(format!("roster_{stem}.csv"));
    let mut w = csv::Writer::from_path(&path)?;
    w.write_record([
        "Date",
        "Day of week",
        "Day shift",
        "Night shift",
        "Off-duty workers",
        "Relievers covering",
    ])?;
    for v in roster.day_views() {
        let off: Vec<String> = v.off_duty.iter().map(|(w, _)| w.clone()).collect();
        let rel: Vec<String> = v.off_duty.iter().map(|(w, r)| format!("{r} for {w}")).collect();
        w.write_record([
            v.date.format("%Y-%m-%d").to_string(),
            v.weekday.clone(),
            slots_text(&v.day_shift),
            slots_text(&v.night_shift),
            off.join("; "),
            rel.join("; "),
        ])?;
    }
    w.flush()?;
    paths.push(path);

    let (workers, relievers) = fairness::summarize(&roster.config, roster);

    let path = dir.join(format!("worker_summary_{stem}.csv"));
    let mut w = csv::Writer::from_path(&path)?;
    w.write_record([
        "ID",
        "Name",
        "Type",
        "Requested off days",
        "Actual off days",
        "Mandatory off dates",
        "Off dates",
        "Day shifts",
        "Night shifts",
        "Working days",
        "Hours worked",
        "Shift switches",
    ])?;
    for s in &workers {
        w.write_record([
            s.id.to_string(),
            s.name.clone(),
            match s.kind {
                WorkerKind::Regular => "regular".to_string(),
                WorkerKind::Reliever => "reliever".to_string(),
            },
            s.requested_off.to_string(),
            s.actual_off.to_string(),
            dates_text(&s.mandatory_off_dates),
            dates_text(&s.off_dates),
            s.day_shifts.to_string(),
            s.night_shifts.to_string(),
            s.working_days.to_string(),
            s.hours_worked.to_string(),
            s.shift_switches.to_string(),
        ])?;
    }
    w.flush()?;
    paths.push(path);

    let path = dir.join(format!("reliever_summary_{stem}.csv"));
    let mut w = csv::Writer::from_path(&path)?;
    w.write_record([
        "ID",
        "Name",
        "Working days (relief)",
        "Standby days",
        "Off days",
        "Requested off days",
        "Day-shift relief",
        "Night-shift relief",
        "Total relief assignments",
        "Shift switches",
    ])?;
    for r in &relievers {
        w.write_record([
            r.id.to_string(),
            r.name.clone(),
            r.working_days.to_string(),
            r.standby_days.to_string(),
            r.off_days.to_string(),
            r.requested_off.to_string(),
            r.relief_day.to_string(),
            r.relief_night.to_string(),
            r.total_relief.to_string(),
            r.shift_switches.to_string(),
        ])?;
    }
    w.flush()?;
    paths.push(path);

    let path = dir.join(format!("report_{stem}.csv"));
    let mut w = csv::Writer::from_path(&path)?;
    w.write_record(["Item", "Value"])?;
    for (k, v) in report_rows(roster) {
        w.write_record([k, v])?;
    }
    w.flush()?;
    paths.push(path);

    Ok(paths)
}
