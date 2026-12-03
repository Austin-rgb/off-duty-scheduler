//! Fairness metrics, per-worker summaries and history-derived weights.

use crate::config::{month_dates, Config};
use crate::history::HistoryProfile;
use crate::models::{
    DistStats, FairnessStats, RelieverSummary, Roster, Shift, Status, WorkerId, WorkerKind,
    WorkerSummary,
};

/// Max extra weight a worker can accumulate from past unfulfilled requests.
const BOOST_STEP: f64 = 0.05;
const BOOST_CAP_MONTHS: u32 = 8;
/// Clamp (in assignments) on how far a reliever's history can bias this month.
const RELIEF_HISTORY_CLAMP: f64 = 3.0;

/// Multiplier (>= 1) on a regular worker's shortfall cost: workers whose
/// requests were unfulfilled in recent months are shorted less this month.
pub fn regular_history_boost(history: &HistoryProfile, id: WorkerId) -> f64 {
    let missed = history.unfulfilled_regular.get(&id).copied().unwrap_or(0);
    1.0 + BOOST_STEP * f64::from(missed.min(BOOST_CAP_MONTHS))
}

/// Per-assignment cost offsets for relievers, aligned with `ids`.  Relievers who
/// carried more relief work historically get a positive cost, lighter ones a
/// negative cost, so ties are broken toward evening out cumulative workload.
pub fn reliever_history_costs(history: &HistoryProfile, ids: &[WorkerId]) -> Vec<f64> {
    if ids.is_empty() {
        return Vec::new();
    }
    let loads: Vec<f64> = ids
        .iter()
        .map(|id| f64::from(history.relief_load.get(id).copied().unwrap_or(0)))
        .collect();
    let mean = loads.iter().sum::<f64>() / loads.len() as f64;
    loads
        .iter()
        .map(|l| (l - mean).clamp(-RELIEF_HISTORY_CLAMP, RELIEF_HISTORY_CLAMP))
        .collect()
}

pub fn dist_stats(values: &[f64]) -> DistStats {
    if values.is_empty() {
        return DistStats::default();
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
    DistStats {
        min: values.iter().copied().fold(f64::INFINITY, f64::min),
        max: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        mean,
        std_dev: var.sqrt(),
    }
}

/// Jain's fairness index in (0, 1]; 1 means perfectly equal.
pub fn jain_index(values: &[f64]) -> f64 {
    let sum: f64 = values.iter().sum();
    let sq: f64 = values.iter().map(|v| v * v).sum();
    if values.is_empty() || sq == 0.0 {
        1.0
    } else {
        sum * sum / (values.len() as f64 * sq)
    }
}

/// Per-worker summaries (all workers) and the reliever-specific view.
pub fn summarize(cfg: &Config, roster: &Roster) -> (Vec<WorkerSummary>, Vec<RelieverSummary>) {
    let dates = month_dates(cfg.year, cfg.month).unwrap_or_default();
    let status = roster.status_map();
    let mut workers = Vec::with_capacity(cfg.workers.len());
    let mut relievers = Vec::new();

    for w in &cfg.workers {
        let (mut work, mut standby, mut day, mut night) = (0u32, 0u32, 0u32, 0u32);
        let (mut relief_day, mut relief_night, mut switches) = (0u32, 0u32, 0u32);
        let mut off_dates = Vec::new();
        let mut prev: Option<Shift> = None;

        for d in &dates {
            let mut today: Option<Shift> = None;
            match status.get(&(*d, w.id)) {
                Some(Status::Work { shift }) => {
                    work += 1;
                    today = Some(*shift);
                    match shift {
                        Shift::Day => day += 1,
                        Shift::Night => night += 1,
                    }
                }
                Some(Status::Relief { shift, .. }) => {
                    work += 1;
                    today = Some(*shift);
                    match shift {
                        Shift::Day => {
                            day += 1;
                            relief_day += 1;
                        }
                        Shift::Night => {
                            night += 1;
                            relief_night += 1;
                        }
                    }
                }
                Some(Status::Off) => off_dates.push(*d),
                Some(Status::Standby) => standby += 1,
                None => {}
            }
            // Only calendar-adjacent working days count as a switch.
            if let (Some(p), Some(t)) = (prev, today) {
                if p != t {
                    switches += 1;
                }
            }
            prev = today;
        }

        let requested = w.requested(&cfg.settings);
        let actual = off_dates.len() as u32;
        let mut mandatory = w.mandatory_off_dates.clone();
        mandatory.sort();
        mandatory.dedup();
        let summary = WorkerSummary {
            id: w.id,
            name: w.name.clone(),
            kind: w.kind,
            requested_off: requested,
            mandatory_off_dates: mandatory,
            off_dates,
            actual_off: actual,
            unfulfilled: requested.saturating_sub(actual),
            day_shifts: day,
            night_shifts: night,
            working_days: work,
            standby_days: standby,
            hours_worked: work * cfg.settings.shift_duration_hours,
            shift_switches: switches,
            relief_day,
            relief_night,
        };
        if w.kind == WorkerKind::Reliever {
            relievers.push(RelieverSummary {
                id: w.id,
                name: w.name.clone(),
                working_days: work,
                off_days: actual,
                standby_days: standby,
                requested_off: requested,
                relief_day,
                relief_night,
                total_relief: relief_day + relief_night,
                shift_switches: switches,
            });
        }
        workers.push(summary);
    }
    (workers, relievers)
}

pub fn fairness_stats(workers: &[WorkerSummary], relievers: &[RelieverSummary]) -> FairnessStats {
    let reg: Vec<&WorkerSummary> = workers
        .iter()
        .filter(|w| w.kind == WorkerKind::Regular)
        .collect();
    let off: Vec<f64> = reg.iter().map(|w| f64::from(w.actual_off)).collect();
    let load: Vec<f64> = relievers.iter().map(|r| f64::from(r.total_relief)).collect();
    let load_stats = dist_stats(&load);
    FairnessStats {
        regular_off: dist_stats(&off),
        regular_off_jain_index: jain_index(&off),
        reliever_load_spread: load_stats.max - load_stats.min,
        reliever_load: load_stats,
        total_reliever_switches: relievers.iter().map(|r| r.shift_switches).sum(),
        unmet_regular_off_days: reg.iter().map(|w| w.unfulfilled).sum(),
        unmet_reliever_off_days: workers
            .iter()
            .filter(|w| w.kind == WorkerKind::Reliever)
            .map(|w| w.unfulfilled)
            .sum(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jain_is_one_for_equal_values() {
        assert!((jain_index(&[4.0, 4.0, 4.0]) - 1.0).abs() < 1e-12);
        assert!(jain_index(&[8.0, 0.0, 0.0, 0.0]) < 0.3);
        assert_eq!(jain_index(&[]), 1.0);
    }

    #[test]
    fn dist_stats_basic() {
        let s = dist_stats(&[1.0, 3.0]);
        assert_eq!(s.min, 1.0);
        assert_eq!(s.max, 3.0);
        assert_eq!(s.mean, 2.0);
        assert!((s.std_dev - 1.0).abs() < 1e-12);
    }

    #[test]
    fn history_costs_center_on_mean_and_clamp() {
        let mut h = HistoryProfile::default();
        h.relief_load.insert(1, 30);
        h.relief_load.insert(2, 0);
        let c = reliever_history_costs(&h, &[1, 2]);
        assert_eq!(c, vec![3.0, -3.0]);
    }

    #[test]
    fn boost_grows_then_caps() {
        let mut h = HistoryProfile::default();
        assert_eq!(regular_history_boost(&h, 1), 1.0);
        h.unfulfilled_regular.insert(1, 100);
        assert!((regular_history_boost(&h, 1) - 1.4).abs() < 1e-12);
    }
}
