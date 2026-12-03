//! Constructive planner (default optimizer): no solver, runs in milliseconds.
//!
//! Steps (each maps to the way a roster is made by hand):
//! 1. Mandatory/unavailable dates are pinned first and never moved.
//! 2. Reliever rest days are placed on the days with the most spare relief
//!    capacity, so relievers always get their own days off.
//! 3. Flexible regular off days are dealt out in fair rounds (one day per worker
//!    per round, workers shorted in earlier months first).  Each worker's day is
//!    the best-scoring date with spare capacity: flat reliever load, the worker's
//!    consecutive/distributed pattern, and clustering off days of the same shift
//!    on adjacent dates (so one reliever can stay on one shift).  When a date is
//!    full the worker is "negotiated" to the next best date; when no date is left
//!    the request is reduced and reported.
//! 4. Reliever assignment is greedy per day: lowest cumulative workload first,
//!    with a penalty for switching shift versus the previous calendar day.
//!
//! The result is a `Plan`; it is turned into a roster and independently validated
//! exactly like a solver result, so validity never depends on this heuristic.

use crate::constraints::{noise, Problem};
use crate::error::{Result, SchedulerError};
use crate::fairness;
use crate::history::HistoryProfile;
use crate::models::{OffPattern, Shift, WorkerId};

/// Solver-neutral decision set: who is off, who rests, who covers which shift.
#[derive(Debug, Clone)]
pub struct Plan {
    /// `off[regular][day]`
    pub off: Vec<Vec<bool>>,
    /// `rest[reliever][day]`
    pub rest: Vec<Vec<bool>>,
    /// `cover[reliever][day]`: shift being covered, if any.
    pub cover: Vec<Vec<Option<Shift>>>,
}

const ADJ_SAME_SHIFT: f64 = 8.0;
const ADJ_OTHER_SHIFT: f64 = -12.0;
const SLACK_WEIGHT: f64 = 3.0;

fn pattern_score(
    row: &[bool],
    d: usize,
    pattern: OffPattern,
    remaining: usize,
    free: &dyn Fn(usize) -> bool,
) -> f64 {
    match pattern {
        OffPattern::None => 0.0,
        OffPattern::Consecutive => {
            let adjacent = (d > 0 && row[d - 1]) || (d + 1 < row.len() && row[d + 1]);
            if adjacent {
                50.0
            } else if row.iter().any(|x| *x) {
                0.0
            } else {
                // First day of a block: prefer starts with room to grow.
                let mut run = 0usize;
                let mut k = d;
                while k < row.len() && run <= remaining && free(k) && !row[k] {
                    run += 1;
                    k += 1;
                }
                5.0 * run as f64
            }
        }
        OffPattern::Distributed => {
            let lo = d.saturating_sub(6);
            let hi = (d + 7).min(row.len());
            let mut penalty = 0.0;
            for k in lo..hi {
                if row[k] {
                    penalty += if k.abs_diff(d) == 1 { 100.0 } else { 40.0 };
                }
            }
            -penalty
        }
    }
}

/// Bonus for off days of the same shift on neighbouring dates, penalty for the
/// other shift (a reliever would have to switch between them).
fn shift_adjacency(p: &Problem, off: &[Vec<bool>], wi: usize, d: usize) -> f64 {
    let nd = p.dates.len();
    let shift = p.regulars[wi].shifts[d];
    let mut score = 0.0;
    let mut neighbours = [None, None];
    if d > 0 {
        neighbours[0] = Some(d - 1);
    }
    if d + 1 < nd {
        neighbours[1] = Some(d + 1);
    }
    for k in neighbours.into_iter().flatten() {
        for wj in 0..p.regulars.len() {
            if wj != wi && off[wj][k] {
                score += if p.regulars[wj].shifts[k] == shift {
                    ADJ_SAME_SHIFT
                } else {
                    ADJ_OTHER_SHIFT
                };
            }
        }
    }
    score
}

pub fn plan(p: &Problem, history: &HistoryProfile, seed: Option<u64>) -> Result<Plan> {
    let nd = p.dates.len();
    let nr = p.regulars.len();
    let nv = p.relievers.len();
    let jitter = |a: u64, b: u64, c: u64| -> f64 {
        match seed {
            Some(s) => noise(s, a, b, c),
            None => 0.0,
        }
    };

    let mut off = vec![vec![false; nd]; nr];
    let mut rest = vec![vec![false; nd]; nv];
    // need[d]: regulars off on d.  cap[d]: relievers not resting on d.
    let mut need = vec![0i32; nd];
    let mut cap = vec![nv as i32; nd];

    // 1. Pin mandatory / unavailable dates.
    for (wi, r) in p.regulars.iter().enumerate() {
        for d in 0..nd {
            if r.forced_off[d] {
                off[wi][d] = true;
                need[d] += 1;
            }
        }
    }
    for (ri, v) in p.relievers.iter().enumerate() {
        for d in 0..nd {
            if v.forced_rest[d] {
                rest[ri][d] = true;
                cap[d] -= 1;
            }
        }
    }
    for d in 0..nd {
        if need[d] > cap[d] {
            return Err(SchedulerError::Internal(format!(
                "{}: {} mandatory off days but only {} relievers (pre-flight should have caught this)",
                p.dates[d], need[d], cap[d]
            )));
        }
    }

    // 2. Reliever rest days, on the days with the most spare capacity.
    for ri in 0..nv {
        let forced = rest[ri].iter().filter(|x| **x).count();
        let want = (p.relievers[ri].target.min(p.max_off) as usize).saturating_sub(forced);
        let anchor = ri * nd / nv;
        for placed in 0..want {
            let mut best: Option<(usize, f64)> = None;
            for d in 0..nd {
                if rest[ri][d] || cap[d] - need[d] < 1 {
                    continue;
                }
                let free = |k: usize| cap[k] - need[k] >= 1;
                let dist = ((d + nd - anchor) % nd) as f64;
                let score = f64::from(cap[d] - need[d]) * SLACK_WEIGHT
                    + pattern_score(&rest[ri], d, p.relievers[ri].pattern, want - placed - 1, &free)
                    - dist * 0.01
                    + jitter(7, ri as u64, d as u64) * 0.5;
                let better = match best {
                    None => true,
                    Some((_, b)) => score > b,
                };
                if better {
                    best = Some((d, score));
                }
            }
            match best {
                Some((d, _)) => {
                    rest[ri][d] = true;
                    cap[d] -= 1;
                }
                None => break, // no capacity left: reliever rest is reduced
            }
        }
    }

    // 3. Flexible regular off days, dealt out in fair rounds.
    let mut remaining: Vec<usize> = (0..nr)
        .map(|wi| {
            let have = off[wi].iter().filter(|x| **x).count();
            (p.regulars[wi].target.min(p.max_off) as usize).saturating_sub(have)
        })
        .collect();
    let shorted: Vec<u32> = p
        .regulars
        .iter()
        .map(|r| history.unfulfilled_regular.get(&r.id).copied().unwrap_or(0))
        .collect();
    let mut given = vec![0usize; nr];
    let mut stuck = vec![false; nr];
    let mut round = 0usize;
    loop {
        let mut order: Vec<usize> = (0..nr).filter(|&wi| remaining[wi] > 0 && !stuck[wi]).collect();
        if order.is_empty() {
            break;
        }
        order.sort_by(|&a, &b| {
            shorted[b]
                .cmp(&shorted[a])
                .then_with(|| given[a].cmp(&given[b]))
                .then_with(|| a.cmp(&b))
        });
        for wi in order {
            let mut best: Option<(usize, f64)> = None;
            for d in 0..nd {
                if off[wi][d] || cap[d] - need[d] < 1 {
                    continue;
                }
                let free = |k: usize| cap[k] - need[k] >= 1;
                let score = f64::from(cap[d] - need[d]) * SLACK_WEIGHT
                    + pattern_score(&off[wi], d, p.regulars[wi].pattern, remaining[wi] - 1, &free)
                    + shift_adjacency(p, &off, wi, d)
                    - d as f64 * 0.001
                    + jitter(8, wi as u64, (round * nd + d) as u64) * 0.5;
                let better = match best {
                    None => true,
                    Some((_, b)) => score > b,
                };
                if better {
                    best = Some((d, score));
                }
            }
            match best {
                Some((d, _)) => {
                    off[wi][d] = true;
                    need[d] += 1;
                    remaining[wi] -= 1;
                    given[wi] += 1;
                }
                None => stuck[wi] = true, // request reduced; reported later
            }
        }
        round += 1;
    }

    // 4. Reliever assignment: balanced workload, few shift switches.
    let ids: Vec<WorkerId> = p.relievers.iter().map(|r| r.id).collect();
    let hist_cost = fairness::reliever_history_costs(history, &ids);
    let mut load = vec![0u32; nv];
    let mut prev: Vec<Option<Shift>> = ids
        .iter()
        .map(|id| history.prev_last_shift.get(id).copied())
        .collect();
    let mut cover: Vec<Vec<Option<Shift>>> = vec![vec![None; nd]; nv];

    for d in 0..nd {
        let mut left = [0usize; 2];
        for wi in 0..nr {
            if off[wi][d] {
                left[p.regulars[wi].shifts[d].index()] += 1;
            }
        }
        let mut avail: Vec<usize> = (0..nv).filter(|&ri| !rest[ri][d]).collect();
        while left[0] + left[1] > 0 {
            let mut best: Option<(usize, Shift, f64)> = None;
            for (pos, &ri) in avail.iter().enumerate() {
                for s in Shift::ALL {
                    if left[s.index()] == 0 {
                        continue;
                    }
                    let switch = match prev[ri] {
                        Some(ps) if ps != s => 3.0,
                        _ => 0.0,
                    };
                    let cost = 2.0 * f64::from(load[ri])
                        + 0.5 * hist_cost[ri]
                        + switch
                        + jitter(9, ri as u64, (d * 2 + s.index()) as u64) * 0.01;
                    let better = match best {
                        None => true,
                        Some((_, _, c)) => cost < c,
                    };
                    if better {
                        best = Some((pos, s, cost));
                    }
                }
            }
            let Some((pos, s, _)) = best else {
                return Err(SchedulerError::Internal(format!(
                    "{}: not enough available relievers for {} off-duty worker(s)",
                    p.dates[d],
                    left[0] + left[1]
                )));
            };
            let ri = avail.remove(pos);
            cover[ri][d] = Some(s);
            load[ri] += 1;
            left[s.index()] -= 1;
        }
        for ri in 0..nv {
            prev[ri] = cover[ri][d];
        }
    }

    Ok(Plan { off, rest, cover })
}
