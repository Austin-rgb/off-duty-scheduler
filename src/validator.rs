//! Independent roster validator.
//!
//! This module deliberately does NOT use the optimisation model or `Problem`:
//! it re-derives every rule from the raw `Config` and checks the `Roster`
//! entries one by one, so a bug in the model cannot hide behind the solver.

use std::collections::{HashMap, HashSet};
use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::config::{month_dates, Config, WorkerConfig};
use crate::models::{Roster, Shift, Status, WorkerId, WorkerKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViolationKind {
    RosterMismatch,
    UnknownWorker,
    DateOutOfMonth,
    DuplicateEntry,
    MissingEntry,
    InvalidStatus,
    InvalidShift,
    MandatoryOffViolation,
    AvailabilityViolation,
    ExceedsMaxOff,
    InvalidOffAllocation,
    MissingRelief,
    DoubleCoverage,
    DoubleBookedReliever,
    InvalidCover,
    InsufficientStaffing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Violation {
    pub kind: ViolationKind,
    pub date: Option<NaiveDate>,
    pub worker_ids: Vec<WorkerId>,
    pub message: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.date {
            Some(d) => write!(f, "[{:?}] {d}: {}", self.kind, self.message),
            None => write!(f, "[{:?}] {}", self.kind, self.message),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationReport {
    pub valid: bool,
    pub violations: Vec<Violation>,
}

impl ValidationReport {
    pub fn has(&self, kind: ViolationKind) -> bool {
        self.violations.iter().any(|v| v.kind == kind)
    }
}

struct Sink(Vec<Violation>);

impl Sink {
    fn push(&mut self, kind: ViolationKind, date: Option<NaiveDate>, ids: Vec<WorkerId>, message: String) {
        self.0.push(Violation { kind, date, worker_ids: ids, message });
    }
}

fn finish(sink: Sink) -> ValidationReport {
    ValidationReport {
        valid: sink.0.is_empty(),
        violations: sink.0,
    }
}

pub fn validate(cfg: &Config, roster: &Roster) -> ValidationReport {
    let mut out = Sink(Vec::new());
    let dates = match month_dates(cfg.year, cfg.month) {
        Some(d) => d,
        None => {
            out.push(
                ViolationKind::RosterMismatch,
                None,
                vec![],
                format!("configuration month {}-{:02} is not valid", cfg.year, cfg.month),
            );
            return finish(out);
        }
    };
    let date_set: HashSet<NaiveDate> = dates.iter().copied().collect();
    if roster.year != cfg.year || roster.month != cfg.month {
        out.push(
            ViolationKind::RosterMismatch,
            None,
            vec![],
            format!(
                "roster is for {}-{:02} but the configuration is for {}-{:02}",
                roster.year, roster.month, cfg.year, cfg.month
            ),
        );
    }

    let workers: HashMap<WorkerId, &WorkerConfig> = cfg.workers.iter().map(|w| (w.id, w)).collect();
    let name = |id: WorkerId| -> String {
        workers
            .get(&id)
            .map(|w| w.name.clone())
            .unwrap_or_else(|| format!("#{id}"))
    };

    // Index entries; report structural problems.
    let mut by_key: HashMap<(NaiveDate, WorkerId), Vec<Status>> = HashMap::new();
    for e in &roster.entries {
        if !workers.contains_key(&e.worker_id) {
            out.push(
                ViolationKind::UnknownWorker,
                Some(e.date),
                vec![e.worker_id],
                format!("entry refers to unknown worker id {}", e.worker_id),
            );
            continue;
        }
        if !date_set.contains(&e.date) {
            out.push(
                ViolationKind::DateOutOfMonth,
                Some(e.date),
                vec![e.worker_id],
                format!("{} has an entry outside {}-{:02}", name(e.worker_id), cfg.year, cfg.month),
            );
            continue;
        }
        by_key.entry((e.date, e.worker_id)).or_default().push(e.status);
    }

    // Per-worker, per-date checks.
    let mut off_counts: HashMap<WorkerId, u32> = HashMap::new();
    let mut effective: HashMap<(NaiveDate, WorkerId), Status> = HashMap::new();
    for w in &cfg.workers {
        let forced = w.forced_off_dates();
        for date in &dates {
            let Some(list) = by_key.get(&(*date, w.id)) else {
                out.push(
                    ViolationKind::MissingEntry,
                    Some(*date),
                    vec![w.id],
                    format!("{} has no entry", w.name),
                );
                continue;
            };
            if list.len() > 1 {
                out.push(
                    ViolationKind::DuplicateEntry,
                    Some(*date),
                    vec![w.id],
                    format!(
                        "{} has {} entries on the same date (a worker cannot hold two assignments per date)",
                        w.name,
                        list.len()
                    ),
                );
            }
            let st = list[0];
            effective.insert((*date, w.id), st);

            match (w.kind, st) {
                (WorkerKind::Regular, Status::Relief { .. }) | (WorkerKind::Regular, Status::Standby) => {
                    out.push(
                        ViolationKind::InvalidStatus,
                        Some(*date),
                        vec![w.id],
                        format!("{} is a regular worker but has status {st:?}", w.name),
                    );
                }
                (WorkerKind::Reliever, Status::Work { .. }) => {
                    out.push(
                        ViolationKind::InvalidStatus,
                        Some(*date),
                        vec![w.id],
                        format!("{} is a reliever and cannot hold a regular assignment", w.name),
                    );
                }
                _ => {}
            }
            if let (WorkerKind::Regular, Status::Work { shift }) = (w.kind, st) {
                let expected = w.shift_on(*date);
                if expected != Some(shift) {
                    out.push(
                        ViolationKind::InvalidShift,
                        Some(*date),
                        vec![w.id],
                        format!(
                            "{} works the {shift} shift but is configured for {}",
                            w.name,
                            expected.map(|s| s.to_string()).unwrap_or_else(|| "no shift".into())
                        ),
                    );
                }
            }
            if forced.contains(date) && st != Status::Off {
                let (kind, what) = if w.mandatory_off_dates.contains(date) {
                    (ViolationKind::MandatoryOffViolation, "mandatory off-duty date")
                } else {
                    (ViolationKind::AvailabilityViolation, "unavailable date")
                };
                out.push(
                    kind,
                    Some(*date),
                    vec![w.id],
                    format!("{} is scheduled ({st:?}) on a {what}", w.name),
                );
            }
            if st == Status::Off {
                *off_counts.entry(w.id).or_insert(0) += 1;
            }
        }

        let count = off_counts.get(&w.id).copied().unwrap_or(0);
        let requested = w.requested(&cfg.settings);
        let allowed = requested.max(forced.len() as u32);
        if count > cfg.settings.max_off_days {
            out.push(
                ViolationKind::ExceedsMaxOff,
                None,
                vec![w.id],
                format!(
                    "{} has {count} off days, above the monthly maximum of {}",
                    w.name, cfg.settings.max_off_days
                ),
            );
        } else if count > allowed {
            out.push(
                ViolationKind::InvalidOffAllocation,
                None,
                vec![w.id],
                format!(
                    "{} has {count} off days but only {allowed} were requested/mandatory",
                    w.name
                ),
            );
        }
    }

    // Relief coverage.
    let mut by_reliever: HashMap<(NaiveDate, WorkerId), Vec<WorkerId>> = HashMap::new();
    let mut by_covered: HashMap<(NaiveDate, WorkerId), Vec<(WorkerId, Shift)>> = HashMap::new();
    for e in &roster.entries {
        if let Status::Relief { shift, covers } = e.status {
            if !workers.contains_key(&e.worker_id) || !date_set.contains(&e.date) {
                continue;
            }
            by_reliever.entry((e.date, e.worker_id)).or_default().push(covers);
            by_covered.entry((e.date, covers)).or_default().push((e.worker_id, shift));

            let reliever_ok = workers.get(&e.worker_id).map(|w| w.kind) == Some(WorkerKind::Reliever);
            if !reliever_ok {
                continue; // already reported as InvalidStatus
            }
            match workers.get(&covers) {
                None => out.push(
                    ViolationKind::InvalidCover,
                    Some(e.date),
                    vec![e.worker_id, covers],
                    format!("{} covers unknown worker id {covers}", name(e.worker_id)),
                ),
                Some(c) if c.kind != WorkerKind::Regular => out.push(
                    ViolationKind::InvalidCover,
                    Some(e.date),
                    vec![e.worker_id, covers],
                    format!("{} covers {}, who is not a regular worker", name(e.worker_id), c.name),
                ),
                Some(c) => {
                    if effective.get(&(e.date, covers)) != Some(&Status::Off) {
                        out.push(
                            ViolationKind::InvalidCover,
                            Some(e.date),
                            vec![e.worker_id, covers],
                            format!(
                                "{} covers {}, who is not off duty that day",
                                name(e.worker_id),
                                c.name
                            ),
                        );
                    }
                    if c.shift_on(e.date) != Some(shift) {
                        out.push(
                            ViolationKind::InvalidShift,
                            Some(e.date),
                            vec![e.worker_id, covers],
                            format!(
                                "{} covers {} on the {shift} shift but {}'s assignment is on the {} shift",
                                name(e.worker_id),
                                c.name,
                                c.name,
                                c.shift_on(e.date).map(|s| s.to_string()).unwrap_or_else(|| "unknown".into())
                            ),
                        );
                    }
                }
            }
        }
    }
    for ((date, reliever), covered) in &by_reliever {
        if covered.len() > 1 {
            let names = covered.iter().map(|c| name(*c)).collect::<Vec<_>>().join(", ");
            let mut ids = vec![*reliever];
            ids.extend(covered.iter().copied());
            out.push(
                ViolationKind::DoubleBookedReliever,
                Some(*date),
                ids,
                format!("reliever {} covers {} workers ({names}); only one is allowed per date", name(*reliever), covered.len()),
            );
        }
    }

    let mut filled: HashMap<(NaiveDate, Shift), u32> = HashMap::new();
    for w in cfg.workers.iter().filter(|w| w.kind == WorkerKind::Regular) {
        for date in &dates {
            let Some(slot_shift) = w.shift_on(*date) else { continue };
            match effective.get(&(*date, w.id)) {
                Some(Status::Work { shift }) if *shift == slot_shift => {
                    *filled.entry((*date, slot_shift)).or_insert(0) += 1;
                }
                Some(Status::Off) => {
                    let coverers = by_covered.get(&(*date, w.id)).cloned().unwrap_or_default();
                    match coverers.len() {
                        0 => out.push(
                            ViolationKind::MissingRelief,
                            Some(*date),
                            vec![w.id],
                            format!("{} is off duty but has no reliever assigned", w.name),
                        ),
                        1 => {
                            // The reliever must not be resting on this date.
                            let rel_id = coverers[0].0;
                            if coverers[0].1 == slot_shift
                                && effective.get(&(*date, rel_id)) != Some(&Status::Off)
                            {
                                *filled.entry((*date, slot_shift)).or_insert(0) += 1;
                            }
                        }
                        n => out.push(
                            ViolationKind::DoubleCoverage,
                            Some(*date),
                            std::iter::once(w.id).chain(coverers.iter().map(|c| c.0)).collect(),
                            format!("{} is covered by {n} relievers; exactly one is required", w.name),
                        ),
                    }
                }
                _ => {}
            }
        }
    }
    for date in &dates {
        for s in Shift::ALL {
            let min = cfg.settings.min_staff_per_shift.get(s);
            let have = filled.get(&(*date, s)).copied().unwrap_or(0);
            if min > 0 && have < min {
                out.push(
                    ViolationKind::InsufficientStaffing,
                    Some(*date),
                    vec![],
                    format!("only {have} {s}-shift assignment(s) are staffed but at least {min} are required"),
                );
            }
        }
    }

    finish(out)
}
