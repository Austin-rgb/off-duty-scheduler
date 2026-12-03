//! Pre-solve infeasibility analysis and post-solve diagnostics.

use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::constraints::{Problem, RegularInfo, RelieverInfo};
use crate::models::{Conflict, ConflictKind, Roster, Shift, Status, WorkerKind};
use crate::validator::{self, ValidationReport};

fn join_dates(dates: &[NaiveDate]) -> String {
    dates
        .iter()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn forced_dates(p: &Problem, flags: &[bool]) -> Vec<NaiveDate> {
    flags
        .iter()
        .enumerate()
        .filter(|(_, f)| **f)
        .map(|(i, _)| p.dates[i])
        .collect()
}

/// Detects every problem that makes the month infeasible *independently of any
/// optimisation choice*.  Mandatory dates are never moved: if one of these
/// conflicts exists the scheduler refuses to produce a roster and reports it.
///
/// The per-date capacity test is also sufficient for feasibility, because
/// relievers can cover either shift and flexible off days can always be dropped.
pub fn preflight(p: &Problem) -> Vec<Conflict> {
    let mut out = Vec::new();

    for r in &p.regulars {
        let dates = forced_dates(p, &r.forced_off);
        if dates.len() as u32 > p.max_off {
            out.push(Conflict {
                kind: ConflictKind::MandatoryExceedsMax,
                date: None,
                worker_ids: vec![r.id],
                message: format!(
                    "{} has {} mandatory/unavailable off dates ({}) but at most {} off days are allowed per month",
                    r.name,
                    dates.len(),
                    join_dates(&dates),
                    p.max_off
                ),
            });
        }
    }
    for v in &p.relievers {
        let dates = forced_dates(p, &v.forced_rest);
        if dates.len() as u32 > p.max_off {
            out.push(Conflict {
                kind: ConflictKind::MandatoryExceedsMax,
                date: None,
                worker_ids: vec![v.id],
                message: format!(
                    "reliever {} has {} mandatory/unavailable off dates ({}) but at most {} off days are allowed per month",
                    v.name,
                    dates.len(),
                    join_dates(&dates),
                    p.max_off
                ),
            });
        }
    }

    for (d, date) in p.dates.iter().enumerate() {
        let needing: Vec<&RegularInfo> = p.regulars.iter().filter(|r| r.forced_off[d]).collect();
        let (available, away): (Vec<&RelieverInfo>, Vec<&RelieverInfo>) =
            p.relievers.iter().partition(|v| !v.forced_rest[d]);
        if needing.len() > available.len() {
            let mut ids: Vec<u32> = needing.iter().map(|r| r.id).collect();
            ids.extend(away.iter().map(|v| v.id));
            let names = needing.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ");
            let away_note = if away.is_empty() {
                String::new()
            } else {
                format!(
                    " ({} off/unavailable that day)",
                    away.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", ")
                )
            };
            out.push(Conflict {
                kind: ConflictKind::RelieverCapacity,
                date: Some(*date),
                worker_ids: ids,
                message: format!(
                    "{date}: {} regular worker(s) must be off ({names}) but only {} reliever(s) are available{away_note}; each off-duty worker needs their own reliever",
                    needing.len(),
                    available.len()
                ),
            });
        }
        for s in Shift::ALL {
            let min = p.min_staff[s.index()];
            if min == 0 {
                continue;
            }
            let slots = p.regulars.iter().filter(|r| r.shifts[d] == s).count() as u32;
            if slots < min {
                out.push(Conflict {
                    kind: ConflictKind::InsufficientStaffing,
                    date: Some(*date),
                    worker_ids: p
                        .regulars
                        .iter()
                        .filter(|r| r.shifts[d] == s)
                        .map(|r| r.id)
                        .collect(),
                    message: format!(
                        "{date}: only {slots} {s}-shift assignment(s) are configured but at least {min} are required"
                    ),
                });
            }
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DayCapacity {
    pub date: NaiveDate,
    pub regulars_off: u32,
    pub relievers_off: u32,
    pub relievers_covering: u32,
    pub relievers_standby: u32,
    /// Relievers not on their own off day.
    pub relievers_available: u32,
    /// Available relievers beyond what coverage needed.
    pub spare: u32,
}

pub fn capacity_table(roster: &Roster) -> Vec<DayCapacity> {
    let status = roster.status_map();
    let mut dates: Vec<NaiveDate> = roster.entries.iter().map(|e| e.date).collect();
    dates.sort();
    dates.dedup();
    let mut out = Vec::with_capacity(dates.len());
    for date in dates {
        let (mut reg_off, mut rel_off, mut covering, mut standby) = (0u32, 0u32, 0u32, 0u32);
        for w in &roster.config.workers {
            match (w.kind, status.get(&(date, w.id))) {
                (WorkerKind::Regular, Some(Status::Off)) => reg_off += 1,
                (WorkerKind::Reliever, Some(Status::Off)) => rel_off += 1,
                (WorkerKind::Reliever, Some(Status::Relief { .. })) => covering += 1,
                (WorkerKind::Reliever, Some(Status::Standby)) => standby += 1,
                _ => {}
            }
        }
        let available = covering + standby;
        out.push(DayCapacity {
            date,
            regulars_off: reg_off,
            relievers_off: rel_off,
            relievers_covering: covering,
            relievers_standby: standby,
            relievers_available: available,
            spare: available.saturating_sub(reg_off),
        });
    }
    out
}

#[derive(Debug, Clone)]
pub struct Diagnostics {
    pub year: i32,
    pub month: u32,
    pub capacity: Vec<DayCapacity>,
    pub saturated_dates: Vec<NaiveDate>,
    pub validation: ValidationReport,
    pub notes: Vec<String>,
}

pub fn diagnose(roster: &Roster) -> Diagnostics {
    let capacity = capacity_table(roster);
    let saturated_dates: Vec<NaiveDate> = capacity
        .iter()
        .filter(|c| c.regulars_off > 0 && c.spare == 0)
        .map(|c| c.date)
        .collect();
    let validation = validator::validate(&roster.config, roster);
    let mut notes = Vec::new();
    if let Some(rep) = &roster.report {
        notes.push(format!(
            "{} unfulfilled off-duty request(s); {} regular and {} reliever off day(s) short",
            rep.unfulfilled_requests.len(),
            rep.fairness.unmet_regular_off_days,
            rep.fairness.unmet_reliever_off_days
        ));
        if !saturated_dates.is_empty() && rep.fairness.unmet_regular_off_days > 0 {
            notes.push(format!(
                "reliever capacity was the bottleneck on {} date(s); add relievers or reduce regular off requests to fix the shortfall",
                saturated_dates.len()
            ));
        }
        notes.push(format!(
            "solver {}: {} variables, {} constraints, {} ms",
            rep.solver.backend, rep.solver.variables, rep.solver.constraints, rep.solver.solve_millis
        ));
    } else {
        notes.push("roster carries no scheduling report".to_string());
    }
    Diagnostics {
        year: roster.year,
        month: roster.month,
        capacity,
        saturated_dates,
        validation,
        notes,
    }
}

impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Diagnostics for {}-{:02}", self.year, self.month)?;
        writeln!(
            f,
            "Independent validation: {}",
            if self.validation.valid { "PASS" } else { "FAIL" }
        )?;
        for v in &self.validation.violations {
            writeln!(f, "  ! {v}")?;
        }
        for n in &self.notes {
            writeln!(f, "- {n}")?;
        }
        writeln!(f, "\nReliever capacity per date (spare 0 with regular(s) off = saturated):")?;
        writeln!(
            f,
            "{:<12} {:>11} {:>13} {:>9} {:>9} {:>6}",
            "Date", "Regulars off", "Relievers off", "Covering", "Standby", "Spare"
        )?;
        for c in &self.capacity {
            writeln!(
                f,
                "{:<12} {:>11} {:>13} {:>9} {:>9} {:>6}{}",
                c.date.format("%Y-%m-%d").to_string(),
                c.regulars_off,
                c.relievers_off,
                c.relievers_covering,
                c.relievers_standby,
                c.spare,
                if self.saturated_dates.contains(&c.date) { "  <- saturated" } else { "" }
            )?;
        }
        Ok(())
    }
}
