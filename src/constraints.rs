//! The mathematical scheduling model.
//!
//! # Decision variables (one set per month)
//! * `off[w][d]`      binary: regular worker `w` is off on day `d`
//!   (fixed to 1 on mandatory/unavailable dates).
//! * `rest[v][d]`     binary: reliever `v` is off on day `d` (fixed to 1 on
//!   mandatory/unavailable dates).
//! * `cover[v][d][s]` binary: reliever `v` works shift `s` on day `d`.
//!
//! A reliever's shift is determined by the shift of the slot they cover, so the
//! model only needs *which shift* a reliever works; the concrete regular worker
//! is attached afterwards (`scheduler::extract_roster`).  This is exact, not a
//! heuristic: every off-duty worker on the same date and shift is
//! interchangeable for every objective term, and it shrinks the model from
//! `relievers x workers x days` to `relievers x 2 x days` binaries.
//!
//! # Hard constraints (`add_hard_constraints`) -- never relaxed
//! * H1  a reliever either rests or covers at most ONE slot per date.
//! * H2  for every date and shift, #relievers covering = #off-duty regular
//!   workers on that shift  (every off-duty worker has exactly one reliever,
//!   a reliever covers exactly one worker, and nobody is covered unless off).
//! * H3  monthly off-day caps (`<= min(target, max_off_days)`).
//! * H4  (variable bounds) mandatory/unavailable dates are fixed off; relievers
//!   that are off/unavailable cannot cover.
//!
//! # Soft objectives (`add_soft_objectives`) -- priorities 3..7
//! See `config::Weights`.  Everything here only *prices* deviations.

use std::collections::HashMap;

use chrono::NaiveDate;

use crate::config::{month_dates, Config, Settings, Weights};
use crate::error::{Result, SchedulerError};
use crate::fairness;
use crate::history::HistoryProfile;
use crate::models::{OffPattern, Shift, WorkerId, WorkerKind};
use crate::optimizer::{Model, Sense, VarId};

#[derive(Debug, Clone)]
pub struct RegularInfo {
    pub id: WorkerId,
    pub name: String,
    /// Shift of this worker's slot on each day.
    pub shifts: Vec<Shift>,
    /// Mandatory or unavailable (must be off) per day.
    pub forced_off: Vec<bool>,
    pub requested: u32,
    /// `max(requested, forced days)`: the number of off days we try to give.
    pub target: u32,
    pub pattern: OffPattern,
}

#[derive(Debug, Clone)]
pub struct RelieverInfo {
    pub id: WorkerId,
    pub name: String,
    pub forced_rest: Vec<bool>,
    pub requested: u32,
    pub target: u32,
    pub pattern: OffPattern,
}

/// Configuration resolved onto a day index (0-based within the month).
#[derive(Debug, Clone)]
pub struct Problem {
    pub year: i32,
    pub month: u32,
    pub dates: Vec<NaiveDate>,
    pub max_off: u32,
    pub min_staff: [u32; 2],
    pub regulars: Vec<RegularInfo>,
    pub relievers: Vec<RelieverInfo>,
}

impl Problem {
    pub fn from_config(cfg: &Config) -> Result<Self> {
        let dates = month_dates(cfg.year, cfg.month).ok_or_else(|| {
            SchedulerError::InvalidConfig(vec![format!(
                "invalid month/year {}-{:02}",
                cfg.year, cfg.month
            )])
        })?;
        let index: HashMap<NaiveDate, usize> =
            dates.iter().enumerate().map(|(i, d)| (*d, i)).collect();
        let mut regulars = Vec::new();
        let mut relievers = Vec::new();

        for w in &cfg.workers {
            let mut forced = vec![false; dates.len()];
            for d in w.forced_off_dates() {
                if let Some(&i) = index.get(&d) {
                    forced[i] = true;
                }
            }
            let n_forced = forced.iter().filter(|f| **f).count() as u32;
            let requested = w.requested(&cfg.settings);
            let target = requested.max(n_forced);
            match w.kind {
                WorkerKind::Regular => {
                    let mut shifts = Vec::with_capacity(dates.len());
                    for d in &dates {
                        shifts.push(w.shift_on(*d).ok_or_else(|| {
                            SchedulerError::Internal(format!(
                                "regular worker {} has no shift on {d}",
                                w.name
                            ))
                        })?);
                    }
                    regulars.push(RegularInfo {
                        id: w.id,
                        name: w.name.clone(),
                        shifts,
                        forced_off: forced,
                        requested,
                        target,
                        pattern: w.off_pattern,
                    });
                }
                WorkerKind::Reliever => relievers.push(RelieverInfo {
                    id: w.id,
                    name: w.name.clone(),
                    forced_rest: forced,
                    requested,
                    target,
                    pattern: w.off_pattern,
                }),
            }
        }
        Ok(Self {
            year: cfg.year,
            month: cfg.month,
            dates,
            max_off: cfg.settings.max_off_days,
            min_staff: [
                cfg.settings.min_staff_per_shift.day,
                cfg.settings.min_staff_per_shift.night,
            ],
            regulars,
            relievers,
        })
    }
}

/// Handles to the decision variables, indexed as documented in the module docs.
pub struct ModelVars {
    pub off: Vec<Vec<VarId>>,
    pub rest: Vec<Vec<VarId>>,
    pub cover: Vec<Vec<[VarId; 2]>>,
}

pub struct BuiltModel {
    pub model: Model,
    pub vars: ModelVars,
}

pub struct Inputs<'a> {
    pub problem: &'a Problem,
    pub weights: &'a Weights,
    pub settings: &'a Settings,
    pub history: &'a HistoryProfile,
    pub seed: Option<u64>,
}

pub fn build_model(inp: &Inputs<'_>) -> BuiltModel {
    let mut m = Model::default();
    let vars = add_variables(&mut m, inp.problem);
    add_hard_constraints(&mut m, inp.problem, &vars);
    add_soft_objectives(&mut m, inp, &vars);
    BuiltModel { model: m, vars }
}

fn add_variables(m: &mut Model, p: &Problem) -> ModelVars {
    let nd = p.dates.len();
    let mut off = Vec::with_capacity(p.regulars.len());
    for r in &p.regulars {
        let mut row = Vec::with_capacity(nd);
        for d in 0..nd {
            row.push(if r.forced_off[d] {
                m.add_int(1.0, 1.0)
            } else {
                m.add_int(0.0, 1.0)
            });
        }
        off.push(row);
    }
    let mut rest = Vec::with_capacity(p.relievers.len());
    let mut cover = Vec::with_capacity(p.relievers.len());
    for v in &p.relievers {
        let mut rrow = Vec::with_capacity(nd);
        let mut crow = Vec::with_capacity(nd);
        for d in 0..nd {
            if v.forced_rest[d] {
                rrow.push(m.add_int(1.0, 1.0));
                crow.push([m.add_int(0.0, 0.0), m.add_int(0.0, 0.0)]);
            } else {
                rrow.push(m.add_int(0.0, 1.0));
                crow.push([m.add_int(0.0, 1.0), m.add_int(0.0, 1.0)]);
            }
        }
        rest.push(rrow);
        cover.push(crow);
    }
    ModelVars { off, rest, cover }
}

fn add_hard_constraints(m: &mut Model, p: &Problem, v: &ModelVars) {
    let nd = p.dates.len();

    // H1: one assignment per reliever per date, none on a rest day.
    for ri in 0..p.relievers.len() {
        for d in 0..nd {
            m.add_constraint(
                vec![
                    (v.cover[ri][d][0], 1.0),
                    (v.cover[ri][d][1], 1.0),
                    (v.rest[ri][d], 1.0),
                ],
                Sense::Le,
                1.0,
            );
        }
    }

    // H2: coverage balance per date and shift.
    for d in 0..nd {
        for s in Shift::ALL {
            let mut terms: Vec<(VarId, f64)> = Vec::new();
            for ri in 0..p.relievers.len() {
                terms.push((v.cover[ri][d][s.index()], 1.0));
            }
            for (wi, r) in p.regulars.iter().enumerate() {
                if r.shifts[d] == s {
                    terms.push((v.off[wi][d], -1.0));
                }
            }
            if !terms.is_empty() {
                m.add_constraint(terms, Sense::Eq, 0.0);
            }
        }
    }

    // H3: monthly off-day caps.
    for (wi, r) in p.regulars.iter().enumerate() {
        let terms = v.off[wi].iter().map(|x| (*x, 1.0)).collect();
        m.add_constraint(terms, Sense::Le, f64::from(r.target.min(p.max_off)));
    }
    for (ri, r) in p.relievers.iter().enumerate() {
        let terms = v.rest[ri].iter().map(|x| (*x, 1.0)).collect();
        m.add_constraint(terms, Sense::Le, f64::from(r.target.min(p.max_off)));
    }
}

/// Links a shortfall variable to an off-day row and prices it.
/// `sf >= target - sum(row)`, `sf >= 0`.  Returns the shortfall variable.
fn add_allocation(m: &mut Model, row: &[VarId], target: u32, cat: &'static str, coef: f64) -> VarId {
    let sf = m.add_cont(0.0, f64::from(target));
    let mut terms: Vec<(VarId, f64)> = row.iter().map(|v| (*v, 1.0)).collect();
    terms.push((sf, 1.0));
    m.add_constraint(terms, Sense::Ge, f64::from(target));
    m.add_objective(cat, sf, coef);
    sf
}

/// `mx >= each sf`; prices `mx` (a min-max fairness term).
fn add_max_link(m: &mut Model, sfs: &[VarId], cat: &'static str, coef: f64, ub: f64) {
    if sfs.len() < 2 {
        return;
    }
    let mx = m.add_cont(0.0, ub);
    for sf in sfs {
        m.add_constraint(vec![(mx, 1.0), (*sf, -1.0)], Sense::Ge, 0.0);
    }
    m.add_objective(cat, mx, coef);
}

fn add_pattern(m: &mut Model, row: &[VarId], pattern: OffPattern, weight: f64) {
    if weight == 0.0 || row.len() < 2 {
        return;
    }
    match pattern {
        OffPattern::None => {}
        OffPattern::Consecutive => {
            // Reward each pair of adjacent off days.
            for d in 0..row.len() - 1 {
                let p = m.add_cont(0.0, 1.0);
                m.add_constraint(vec![(p, 1.0), (row[d], -1.0)], Sense::Le, 0.0);
                m.add_constraint(vec![(p, 1.0), (row[d + 1], -1.0)], Sense::Le, 0.0);
                m.add_objective("pattern", p, -weight);
            }
        }
        OffPattern::Distributed => {
            // Penalise adjacent off days...
            for d in 0..row.len() - 1 {
                let p = m.add_cont(0.0, 1.0);
                m.add_constraint(
                    vec![(p, 1.0), (row[d], -1.0), (row[d + 1], -1.0)],
                    Sense::Ge,
                    -1.0,
                );
                m.add_objective("pattern", p, weight);
            }
            // ...and more than one off day inside any 7-day window.
            if row.len() >= 7 {
                for s in 0..=row.len() - 7 {
                    let ex = m.add_cont(0.0, 7.0);
                    let mut terms = vec![(ex, 1.0)];
                    terms.extend(row[s..s + 7].iter().map(|v| (*v, -1.0)));
                    m.add_constraint(terms, Sense::Ge, -1.0);
                    m.add_objective("pattern", ex, weight);
                }
            }
        }
    }
}

/// splitmix64-style hash mapped to [0, 1): deterministic seeded tie-breaking
/// without an RNG dependency.
pub(crate) fn noise(seed: u64, a: u64, b: u64, c: u64) -> f64 {
    let mut x = seed
        ^ a.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ b.wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ c.wrapping_mul(0x94D0_49BB_1331_11EB);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

fn add_soft_objectives(m: &mut Model, inp: &Inputs<'_>, v: &ModelVars) {
    let p = inp.problem;
    let w = inp.weights;
    let nd = p.dates.len();

    // Priority 3: regular off-duty allocation fairness (+ priority 6 patterns).
    let mut reg_sf = Vec::new();
    for (wi, r) in p.regulars.iter().enumerate() {
        let boost = fairness::regular_history_boost(inp.history, r.id); // priority 7
        let target = r.target.min(p.max_off);
        reg_sf.push(add_allocation(
            m,
            &v.off[wi],
            target,
            "off_shortfall",
            w.off_shortfall * boost,
        ));
        add_pattern(m, &v.off[wi], r.pattern, w.pattern);
    }
    if inp.settings.prefer_equal_off_days {
        add_max_link(m, &reg_sf, "off_shortfall_max", w.off_shortfall_max, nd as f64);
    }

    // Reliever off-duty allocation.
    let mut rel_sf = Vec::new();
    for (ri, r) in p.relievers.iter().enumerate() {
        let target = r.target.min(p.max_off);
        rel_sf.push(add_allocation(
            m,
            &v.rest[ri],
            target,
            "reliever_off_shortfall",
            w.reliever_off_shortfall,
        ));
        add_pattern(m, &v.rest[ri], r.pattern, w.pattern);
    }
    if inp.settings.prefer_equal_off_days {
        add_max_link(
            m,
            &rel_sf,
            "reliever_off_shortfall_max",
            w.reliever_off_shortfall_max,
            nd as f64,
        );
    }

    // Priority 4: reliever workload fairness (spread of relief counts).
    if inp.settings.balance_reliever_workload && p.relievers.len() >= 2 {
        let lmax = m.add_cont(0.0, nd as f64);
        let lmin = m.add_cont(0.0, nd as f64);
        for ri in 0..p.relievers.len() {
            let mut hi = vec![(lmax, 1.0)];
            let mut lo = vec![(lmin, 1.0)];
            for d in 0..nd {
                for s in 0..2 {
                    hi.push((v.cover[ri][d][s], -1.0));
                    lo.push((v.cover[ri][d][s], -1.0));
                }
            }
            m.add_constraint(hi, Sense::Ge, 0.0); // lmax >= load
            m.add_constraint(lo, Sense::Le, 0.0); // lmin <= load
        }
        m.add_objective("reliever_spread", lmax, w.reliever_spread);
        m.add_objective("reliever_spread", lmin, -w.reliever_spread);
    }

    // Priority 5: reliever shift continuity.
    if inp.settings.minimize_shift_switching && w.shift_switch > 0.0 {
        for (ri, rel) in p.relievers.iter().enumerate() {
            for d in 0..nd.saturating_sub(1) {
                let sw = m.add_cont(0.0, 1.0);
                // sw >= day(d) + night(d+1) - 1   and   sw >= night(d) + day(d+1) - 1
                m.add_constraint(
                    vec![
                        (sw, 1.0),
                        (v.cover[ri][d][Shift::Day.index()], -1.0),
                        (v.cover[ri][d + 1][Shift::Night.index()], -1.0),
                    ],
                    Sense::Ge,
                    -1.0,
                );
                m.add_constraint(
                    vec![
                        (sw, 1.0),
                        (v.cover[ri][d][Shift::Night.index()], -1.0),
                        (v.cover[ri][d + 1][Shift::Day.index()], -1.0),
                    ],
                    Sense::Ge,
                    -1.0,
                );
                m.add_objective("shift_switching", sw, w.shift_switch);
            }
            // Carry-over from the last day of the previous month, if stored.
            if let Some(prev) = inp.history.prev_last_shift.get(&rel.id) {
                if nd > 0 {
                    m.add_objective(
                        "shift_switching",
                        v.cover[ri][0][prev.other().index()],
                        w.shift_switch,
                    );
                }
            }
        }
    }

    // Priority 7: historical reliever workload (cheaper for lightly loaded relievers).
    let ids: Vec<WorkerId> = p.relievers.iter().map(|r| r.id).collect();
    let costs = fairness::reliever_history_costs(inp.history, &ids);
    for (ri, c) in costs.iter().enumerate() {
        for d in 0..nd {
            for s in 0..2 {
                m.add_objective("history", v.cover[ri][d][s], w.history * c);
            }
        }
    }

    // Seeded, tiny, sign-neutral perturbation: reproducible tie-breaking.
    if let Some(seed) = inp.seed {
        let eps = w.tie_break;
        if eps > 0.0 {
            for (wi, row) in v.off.iter().enumerate() {
                for (d, var) in row.iter().enumerate() {
                    m.add_objective("tie_break", *var, eps * (noise(seed, 1, wi as u64, d as u64) - 0.5));
                }
            }
            for (ri, row) in v.rest.iter().enumerate() {
                for (d, var) in row.iter().enumerate() {
                    m.add_objective("tie_break", *var, eps * (noise(seed, 2, ri as u64, d as u64) - 0.5));
                }
            }
            for (ri, row) in v.cover.iter().enumerate() {
                for (d, pair) in row.iter().enumerate() {
                    for (s, var) in pair.iter().enumerate() {
                        let key = (d * 2 + s) as u64;
                        m.add_objective("tie_break", *var, eps * (noise(seed, 3, ri as u64, key) - 0.5));
                    }
                }
            }
        }
    }
}
