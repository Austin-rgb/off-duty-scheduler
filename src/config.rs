//! JSON configuration schema, loading and structural validation.
//!
//! Semantic feasibility (mandatory dates versus reliever capacity) is checked
//! separately by `diagnostics::preflight`, because those problems are reported
//! as *infeasibility conflicts* rather than malformed input.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::error::{Result, SchedulerError};
use crate::models::{OffPattern, Shift, WorkerId, WorkerKind};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub month: u32,
    pub year: i32,
    #[serde(default)]
    pub settings: Settings,
    pub workers: Vec<WorkerConfig>,
    #[serde(default)]
    pub optimization: Optimization,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MinStaff {
    pub day: u32,
    pub night: u32,
}

impl MinStaff {
    pub fn get(&self, shift: Shift) -> u32 {
        match shift {
            Shift::Day => self.day,
            Shift::Night => self.night,
        }
    }
}

/// How the roster is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptimizerKind {
    /// Fast constructive planner (default).
    #[default]
    Heuristic,
    /// Mixed-integer optimisation (slower, can be very slow on large rosters).
    Milp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub optimizer: OptimizerKind,
    pub shift_duration_hours: u32,
    /// Hard monthly cap on off days (applies to regular workers and relievers).
    pub max_off_days: u32,
    pub prefer_equal_off_days: bool,
    pub balance_reliever_workload: bool,
    pub minimize_shift_switching: bool,
    /// Minimum number of filled slots required per shift and date.
    pub min_staff_per_shift: MinStaff,
    pub random_seed: Option<u64>,
    /// How many previous months of history influence fairness.
    pub history_months: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            optimizer: OptimizerKind::default(),
            shift_duration_hours: 12,
            max_off_days: 4,
            prefer_equal_off_days: true,
            balance_reliever_workload: true,
            minimize_shift_switching: true,
            min_staff_per_shift: MinStaff::default(),
            random_seed: None,
            history_months: 6,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Optimization {
    pub weights: Weights,
}

/// Objective weights.  The tiers are spaced roughly an order of magnitude
/// apart so that higher priorities dominate lower ones in practice (a weighted
/// approximation of a lexicographic order; see README).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Weights {
    /// Priority 3: cost per unfulfilled regular off day.
    pub off_shortfall: f64,
    /// Priority 3: cost on the largest individual shortfall (spreads reductions).
    pub off_shortfall_max: f64,
    /// Cost per unfulfilled reliever off day.
    pub reliever_off_shortfall: f64,
    pub reliever_off_shortfall_max: f64,
    /// Priority 4: cost on (max load - min load) among relievers.
    pub reliever_spread: f64,
    /// Priority 5: cost per reliever day/night switch on adjacent days.
    pub shift_switch: f64,
    /// Priority 6: off-pattern preference violations.
    pub pattern: f64,
    /// Priority 7: historical fairness.
    pub history: f64,
    /// Magnitude of the seeded tie-breaking perturbation (0 disables).
    pub tie_break: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            off_shortfall: 10_000.0,
            off_shortfall_max: 4_000.0,
            reliever_off_shortfall: 12_000.0,
            reliever_off_shortfall_max: 4_000.0,
            reliever_spread: 600.0,
            shift_switch: 60.0,
            pattern: 6.0,
            // Lowest tier: summed over a month it must not outweigh shift continuity.
            history: 0.5,
            tie_break: 0.001,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerConfig {
    pub id: WorkerId,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: WorkerKind,
    /// Required for regular workers.
    #[serde(default)]
    pub default_shift: Option<Shift>,
    /// Defaults to `settings.max_off_days`.
    #[serde(default)]
    pub requested_off_days: Option<u32>,
    #[serde(default)]
    pub off_pattern: OffPattern,
    #[serde(default)]
    pub mandatory_off_dates: Vec<NaiveDate>,
    /// Dates the worker cannot work.  Treated as forced off days that count
    /// toward the monthly off-day cap.
    #[serde(default)]
    pub unavailable_dates: Vec<NaiveDate>,
    /// "YYYY-MM-DD" -> shift, for regular workers explicitly allowed to change shift.
    #[serde(default)]
    pub shift_overrides: BTreeMap<String, Shift>,
}

impl WorkerConfig {
    pub fn requested(&self, settings: &Settings) -> u32 {
        self.requested_off_days.unwrap_or(settings.max_off_days)
    }

    /// The shift this worker's own slot is on for `date` (override, else default).
    pub fn shift_on(&self, date: NaiveDate) -> Option<Shift> {
        let key = date.format("%Y-%m-%d").to_string();
        self.shift_overrides.get(&key).copied().or(self.default_shift)
    }

    /// Mandatory off dates plus unavailable dates.
    pub fn forced_off_dates(&self) -> BTreeSet<NaiveDate> {
        self.mandatory_off_dates
            .iter()
            .chain(self.unavailable_dates.iter())
            .copied()
            .collect()
    }
}

/// All calendar dates of a month, or `None` for an invalid month/year.
pub fn month_dates(year: i32, month: u32) -> Option<Vec<NaiveDate>> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    Some(first.iter_days().take_while(|d| d.month() == month).collect())
}

pub fn load(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path)?;
    let cfg: Config = serde_json::from_str(&text).map_err(|e| {
        SchedulerError::InvalidConfig(vec![format!("{}: {e}", path.display())])
    })?;
    validate(&cfg)?;
    Ok(cfg)
}

/// Structural validation; returns every problem found, not just the first.
pub fn validate(cfg: &Config) -> Result<()> {
    let dates = match month_dates(cfg.year, cfg.month) {
        Some(d) => d,
        None => {
            return Err(SchedulerError::InvalidConfig(vec![format!(
                "month {} / year {} is not a valid calendar month",
                cfg.month, cfg.year
            )]))
        }
    };
    let in_month: HashSet<NaiveDate> = dates.iter().copied().collect();
    let s = &cfg.settings;
    let mut errors: Vec<String> = Vec::new();

    if s.shift_duration_hours == 0 {
        errors.push("settings.shift_duration_hours must be greater than zero".into());
    }
    if s.max_off_days as usize > dates.len() {
        errors.push(format!(
            "settings.max_off_days ({}) exceeds the number of days in the month ({})",
            s.max_off_days,
            dates.len()
        ));
    }
    if cfg.workers.is_empty() {
        errors.push("at least one worker is required".into());
    }
    let w = &cfg.optimization.weights;
    for (name, value) in [
        ("off_shortfall", w.off_shortfall),
        ("off_shortfall_max", w.off_shortfall_max),
        ("reliever_off_shortfall", w.reliever_off_shortfall),
        ("reliever_off_shortfall_max", w.reliever_off_shortfall_max),
        ("reliever_spread", w.reliever_spread),
        ("shift_switch", w.shift_switch),
        ("pattern", w.pattern),
        ("history", w.history),
        ("tie_break", w.tie_break),
    ] {
        if !value.is_finite() || value < 0.0 {
            errors.push(format!("optimization.weights.{name} must be a finite number >= 0"));
        }
    }

    let mut seen: HashSet<WorkerId> = HashSet::new();
    for worker in &cfg.workers {
        let label = format!("worker '{}' (id {})", worker.name, worker.id);
        if !seen.insert(worker.id) {
            errors.push(format!("{label}: duplicate worker id"));
        }
        if worker.name.trim().is_empty() {
            errors.push(format!("{label}: name must not be empty"));
        }
        if worker.kind == WorkerKind::Regular && worker.default_shift.is_none() {
            errors.push(format!("{label}: regular workers need a default_shift"));
        }
        if let Some(r) = worker.requested_off_days {
            if r > s.max_off_days {
                errors.push(format!(
                    "{label}: requested_off_days ({r}) exceeds settings.max_off_days ({})",
                    s.max_off_days
                ));
            }
        }
        for (field, list) in [
            ("mandatory_off_dates", &worker.mandatory_off_dates),
            ("unavailable_dates", &worker.unavailable_dates),
        ] {
            for d in list {
                if !in_month.contains(d) {
                    errors.push(format!(
                        "{label}: {field} contains {d}, which is outside {}-{:02}",
                        cfg.year, cfg.month
                    ));
                }
            }
        }
        for key in worker.shift_overrides.keys() {
            match NaiveDate::parse_from_str(key, "%Y-%m-%d") {
                Ok(d) if in_month.contains(&d) => {}
                Ok(d) => errors.push(format!(
                    "{label}: shift_overrides date {d} is outside {}-{:02}",
                    cfg.year, cfg.month
                )),
                Err(_) => errors.push(format!(
                    "{label}: shift_overrides key '{key}' is not a YYYY-MM-DD date"
                )),
            }
        }
        if worker.kind == WorkerKind::Reliever && !worker.shift_overrides.is_empty() {
            tracing::warn!("{label}: shift_overrides are ignored for relievers");
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(SchedulerError::InvalidConfig(errors))
    }
}
