//! Orchestration: validate -> pre-flight -> model -> solve -> extract -> verify -> report.
//!
//! Conflict handling:
//! * Structural config errors -> `Err(SchedulerError::InvalidConfig)`.
//! * Mandatory requests that cannot be honoured (too many dates, not enough
//!   relievers on a date, insufficient staffing) -> `Outcome::Infeasible` with
//!   one `Conflict` per problem (date, workers, explanation).  Nothing is moved.
//! * Flexible requests that capacity cannot accommodate are reduced fairly by
//!   the optimiser and listed in `ScheduleReport::unfulfilled_requests`.
//! * The solved roster is always re-checked by `validator`; a failure is an
//!   error, never a silently accepted result.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Instant;

use tracing::{info, warn};

use crate::config::{self, Config, OptimizerKind};
use crate::constraints::{build_model, Inputs, ModelVars, Problem};
use crate::heuristic::{self, Plan};
use crate::diagnostics;
use crate::error::{Result, SchedulerError};
use crate::fairness;
use crate::history::HistoryProfile;
use crate::models::{
    Conflict, Entry, Roster, ScheduleReport, ShortageNote, Shift, SolverStats, Status, UnfulfilledRequest,
    WorkerId, WorkerKind,
};
use crate::optimizer::{self, SolveResult};
use crate::validator::{self, ValidationReport};

#[derive(Debug, Clone)]
pub struct InfeasibilityReport {
    pub year: i32,
    pub month: u32,
    pub conflicts: Vec<Conflict>,
}

impl fmt::Display for InfeasibilityReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "No roster can be generated for {}-{:02}: {} mandatory conflict(s). Nothing was moved or dropped.",
            self.year,
            self.month,
            self.conflicts.len()
        )?;
        for c in &self.conflicts {
            writeln!(f, "  - {c}")?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum Outcome {
    Scheduled(Box<Roster>),
    Infeasible(InfeasibilityReport),
}

pub fn generate(cfg: &Config, history: &HistoryProfile, seed_override: Option<u64>) -> Result<Outcome> {
    config::validate(cfg)?;
    let problem = Problem::from_config(cfg)?;

    let conflicts = diagnostics::preflight(&problem);
    if !conflicts.is_empty() {
        warn!("{} mandatory conflict(s) detected; not solving", conflicts.len());
        return Ok(Outcome::Infeasible(InfeasibilityReport {
            year: cfg.year,
            month: cfg.month,
            conflicts,
        }));
    }

    let seed = seed_override.or(cfg.settings.random_seed);
    let (plan, info) = match cfg.settings.optimizer {
        OptimizerKind::Heuristic => run_heuristic(&problem, history, seed)?,
        OptimizerKind::Milp => run_milp(cfg, &problem, history, seed)?,
    };

    let mut roster = extract_roster(cfg, &problem, &plan, seed)?;
    let validation = validator::validate(cfg, &roster);
    if !validation.valid {
        return Err(SchedulerError::ValidationFailed(
            validation.violations.iter().map(|v| v.to_string()).collect(),
        ));
    }
    roster.report = Some(build_report(cfg, &roster, &validation, &info, seed));
    Ok(Outcome::Scheduled(Box::new(roster)))
}

/// What the report needs to know about how the plan was produced.
struct SolveInfo {
    backend: &'static str,
    objective: f64,
    breakdown: BTreeMap<String, f64>,
    millis: u64,
    variables: usize,
    constraints: usize,
}

fn run_heuristic(
    problem: &Problem,
    history: &HistoryProfile,
    seed: Option<u64>,
) -> Result<(Plan, SolveInfo)> {
    let started = Instant::now();
    let plan = heuristic::plan(problem, history, seed)?;
    let millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    info!(millis, "heuristic plan built");
    Ok((
        plan,
        SolveInfo {
            backend: "heuristic",
            objective: 0.0,
            breakdown: BTreeMap::new(),
            millis,
            variables: 0,
            constraints: 0,
        },
    ))
}

fn run_milp(
    cfg: &Config,
    problem: &Problem,
    history: &HistoryProfile,
    seed: Option<u64>,
) -> Result<(Plan, SolveInfo)> {
    let inputs = Inputs {
        problem,
        weights: &cfg.optimization.weights,
        settings: &cfg.settings,
        history,
        seed,
    };
    let built = build_model(&inputs);
    info!(
        regulars = problem.regulars.len(),
        relievers = problem.relievers.len(),
        days = problem.dates.len(),
        variables = built.model.num_vars(),
        constraints = built.model.num_constraints(),
        backend = optimizer::backend_name(),
        "solving"
    );
    let solution = optimizer::solve(&built.model)?;
    info!(objective = solution.objective, millis = solution.millis, "solved");
    let plan = plan_from_milp(&built.vars, &solution);
    Ok((
        plan,
        SolveInfo {
            backend: optimizer::backend_name(),
            objective: solution.objective,
            breakdown: solution.breakdown.clone(),
            millis: solution.millis,
            variables: built.model.num_vars(),
            constraints: built.model.num_constraints(),
        },
    ))
}

fn plan_from_milp(v: &ModelVars, sol: &SolveResult) -> Plan {
    Plan {
        off: v
            .off
            .iter()
            .map(|row| row.iter().map(|x| sol.is_set(*x)).collect())
            .collect(),
        rest: v
            .rest
            .iter()
            .map(|row| row.iter().map(|x| sol.is_set(*x)).collect())
            .collect(),
        cover: v
            .cover
            .iter()
            .map(|row| {
                row.iter()
                    .map(|pair| Shift::ALL.into_iter().find(|s| sol.is_set(pair[s.index()])))
                    .collect()
            })
            .collect(),
    }
}

/// Turn solver values into entries.  The model fixes *which shift* each
/// reliever works; here the concrete off-duty worker is attached.  A reliever
/// keeps covering the same worker as the previous day when that worker is still
/// off (stable pairings), otherwise pairs are formed in id order.
fn extract_roster(
    cfg: &Config,
    p: &Problem,
    plan: &Plan,
    seed: Option<u64>,
) -> Result<Roster> {
    let nd = p.dates.len();
    let mut entries = Vec::with_capacity(nd * (p.regulars.len() + p.relievers.len()));
    let mut prev_cover: Vec<Option<WorkerId>> = vec![None; p.relievers.len()];

    for d in 0..nd {
        let date = p.dates[d];
        let mut reliever_status: Vec<Status> = vec![Status::Standby; p.relievers.len()];
        let mut reg_status: Vec<Status> = Vec::with_capacity(p.regulars.len());
        for (wi, r) in p.regulars.iter().enumerate() {
            reg_status.push(if plan.off[wi][d] {
                Status::Off
            } else {
                Status::Work { shift: r.shifts[d] }
            });
        }
        for (ri, _) in p.relievers.iter().enumerate() {
            if plan.rest[ri][d] {
                reliever_status[ri] = Status::Off;
            }
        }
        let mut new_cover: Vec<Option<WorkerId>> = vec![None; p.relievers.len()];

        for s in Shift::ALL {
            let mut free: Vec<usize> = (0..p.regulars.len())
                .filter(|wi| p.regulars[*wi].shifts[d] == s && reg_status[*wi] == Status::Off)
                .collect();
            let coverers: Vec<usize> = (0..p.relievers.len())
                .filter(|ri| plan.cover[*ri][d] == Some(s))
                .collect();
            if free.len() != coverers.len() {
                return Err(SchedulerError::Internal(format!(
                    "{date} {s}: {} off-duty workers but {} covering relievers",
                    free.len(),
                    coverers.len()
                )));
            }
            let mut pairs: Vec<(usize, usize)> = Vec::new();
            let mut unmatched = Vec::new();
            for &ri in &coverers {
                if let Some(prev) = prev_cover[ri] {
                    if let Some(pos) = free.iter().position(|wi| p.regulars[*wi].id == prev) {
                        pairs.push((free.remove(pos), ri));
                        continue;
                    }
                }
                unmatched.push(ri);
            }
            pairs.extend(free.into_iter().zip(unmatched));
            for (wi, ri) in pairs {
                let covers = p.regulars[wi].id;
                reliever_status[ri] = Status::Relief { shift: s, covers };
                new_cover[ri] = Some(covers);
            }
        }
        prev_cover = new_cover;

        for (wi, r) in p.regulars.iter().enumerate() {
            entries.push(Entry { date, worker_id: r.id, status: reg_status[wi] });
        }
        for (ri, r) in p.relievers.iter().enumerate() {
            entries.push(Entry { date, worker_id: r.id, status: reliever_status[ri] });
        }
    }

    Ok(Roster {
        year: cfg.year,
        month: cfg.month,
        seed,
        config: cfg.clone(),
        entries,
        report: None,
    })
}

fn build_report(
    cfg: &Config,
    roster: &Roster,
    validation: &ValidationReport,
    info: &SolveInfo,
    seed: Option<u64>,
) -> ScheduleReport {
    let (workers, relievers) = fairness::summarize(cfg, roster);
    let fairness_stats = fairness::fairness_stats(&workers, &relievers);

    let unfulfilled_requests: Vec<UnfulfilledRequest> = workers
        .iter()
        .filter(|w| w.actual_off < w.requested_off)
        .map(|w| UnfulfilledRequest {
            worker_id: w.id,
            name: w.name.clone(),
            kind: w.kind,
            requested: w.requested_off,
            allocated: w.actual_off,
            reason: match w.kind {
                WorkerKind::Regular => {
                    "reliever capacity: every remaining date would have left a slot uncovered".to_string()
                }
                WorkerKind::Reliever => {
                    "rest day would have left an off-duty regular worker without a reliever".to_string()
                }
            },
        })
        .collect();

    let reliever_shortages: Vec<ShortageNote> = if fairness_stats.unmet_regular_off_days > 0 {
        diagnostics::capacity_table(roster)
            .into_iter()
            .filter(|c| c.regulars_off > 0 && c.spare == 0)
            .map(|c| ShortageNote {
                date: c.date,
                regulars_off: c.regulars_off,
                relievers_available: c.relievers_available,
            })
            .collect()
    } else {
        Vec::new()
    };

    // The heuristic has no objective of its own: price the result with the
    // configured weights so reports are comparable with the MILP mode.
    let (objective_total, objective_breakdown) = if info.backend == "heuristic" {
        let w = &cfg.optimization.weights;
        let mut b: BTreeMap<String, f64> = BTreeMap::new();
        b.insert("off_shortfall".into(), w.off_shortfall * f64::from(fairness_stats.unmet_regular_off_days));
        b.insert(
            "reliever_off_shortfall".into(),
            w.reliever_off_shortfall * f64::from(fairness_stats.unmet_reliever_off_days),
        );
        b.insert("reliever_spread".into(), w.reliever_spread * fairness_stats.reliever_load_spread);
        b.insert(
            "shift_switching".into(),
            w.shift_switch * f64::from(fairness_stats.total_reliever_switches),
        );
        (b.values().sum(), b)
    } else {
        (info.objective, info.breakdown.clone())
    };

    ScheduleReport {
        hard_constraints_satisfied: validation.valid,
        violations: validation.violations.iter().map(|v| v.to_string()).collect(),
        unfulfilled_requests,
        infeasible_mandatory: Vec::new(),
        reliever_shortages,
        fairness: fairness_stats,
        objective_total,
        objective_breakdown,
        solver: SolverStats {
            backend: info.backend.to_string(),
            variables: info.variables,
            constraints: info.constraints,
            solve_millis: info.millis,
            seed,
        },
    }
}
