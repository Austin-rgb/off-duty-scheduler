//! Core domain types shared by every module.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::str::FromStr;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::config::Config;

pub type WorkerId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shift {
    Day,
    Night,
}

impl Shift {
    pub const ALL: [Shift; 2] = [Shift::Day, Shift::Night];

    pub fn index(self) -> usize {
        match self {
            Shift::Day => 0,
            Shift::Night => 1,
        }
    }

    pub fn other(self) -> Shift {
        match self {
            Shift::Day => Shift::Night,
            Shift::Night => Shift::Day,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Shift::Day => "day",
            Shift::Night => "night",
        }
    }
}

impl fmt::Display for Shift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

impl FromStr for Shift {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "day" => Ok(Shift::Day),
            "night" => Ok(Shift::Night),
            other => Err(format!("unknown shift '{other}'")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkerKind {
    Regular,
    Reliever,
}

impl WorkerKind {
    pub fn label(self) -> &'static str {
        match self {
            WorkerKind::Regular => "regular",
            WorkerKind::Reliever => "reliever",
        }
    }
}

impl fmt::Display for WorkerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Preferred shape of a worker's monthly off days.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OffPattern {
    /// Group off days into as few blocks as possible.
    Consecutive,
    /// Spread off days apart (no neighbours, at most one per 7-day window).
    Distributed,
    /// No preference.
    #[default]
    None,
}

/// What one worker does on one date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Status {
    /// Regular worker working their own slot.
    Work { shift: Shift },
    /// Off duty (regular or reliever).
    Off,
    /// Reliever covering the regular worker `covers` on `shift`.
    Relief { shift: Shift, covers: WorkerId },
    /// Reliever neither covering nor resting.
    Standby,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub date: NaiveDate,
    pub worker_id: WorkerId,
    pub status: Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    MandatoryExceedsMax,
    RelieverCapacity,
    InsufficientStaffing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conflict {
    pub kind: ConflictKind,
    pub date: Option<NaiveDate>,
    pub worker_ids: Vec<WorkerId>,
    pub message: String,
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{:?}] {}", self.kind, self.message)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnfulfilledRequest {
    pub worker_id: WorkerId,
    pub name: String,
    pub kind: WorkerKind,
    pub requested: u32,
    pub allocated: u32,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortageNote {
    pub date: NaiveDate,
    pub regulars_off: u32,
    pub relievers_available: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DistStats {
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub std_dev: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FairnessStats {
    pub regular_off: DistStats,
    pub regular_off_jain_index: f64,
    pub reliever_load: DistStats,
    pub reliever_load_spread: f64,
    pub total_reliever_switches: u32,
    pub unmet_regular_off_days: u32,
    pub unmet_reliever_off_days: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SolverStats {
    pub backend: String,
    pub variables: usize,
    pub constraints: usize,
    pub solve_millis: u64,
    pub seed: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleReport {
    pub hard_constraints_satisfied: bool,
    pub violations: Vec<String>,
    pub unfulfilled_requests: Vec<UnfulfilledRequest>,
    pub infeasible_mandatory: Vec<Conflict>,
    pub reliever_shortages: Vec<ShortageNote>,
    pub fairness: FairnessStats,
    pub objective_total: f64,
    pub objective_breakdown: BTreeMap<String, f64>,
    pub solver: SolverStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerSummary {
    pub id: WorkerId,
    pub name: String,
    pub kind: WorkerKind,
    pub requested_off: u32,
    pub mandatory_off_dates: Vec<NaiveDate>,
    pub off_dates: Vec<NaiveDate>,
    pub actual_off: u32,
    pub unfulfilled: u32,
    pub day_shifts: u32,
    pub night_shifts: u32,
    pub working_days: u32,
    pub standby_days: u32,
    pub hours_worked: u32,
    pub shift_switches: u32,
    pub relief_day: u32,
    pub relief_night: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelieverSummary {
    pub id: WorkerId,
    pub name: String,
    /// Days spent covering a regular worker.
    pub working_days: u32,
    pub off_days: u32,
    pub standby_days: u32,
    pub requested_off: u32,
    pub relief_day: u32,
    pub relief_night: u32,
    pub total_relief: u32,
    pub shift_switches: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Roster {
    pub year: i32,
    pub month: u32,
    pub seed: Option<u64>,
    /// The configuration the roster was generated from (makes the file self-contained).
    pub config: Config,
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub report: Option<ScheduleReport>,
}

#[derive(Debug, Clone)]
pub struct SlotView {
    /// Who physically fills the slot.
    pub worker: String,
    /// `Some(regular)` when `worker` is a reliever covering `regular`.
    pub covering: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DayView {
    pub date: NaiveDate,
    pub weekday: String,
    pub day_shift: Vec<SlotView>,
    pub night_shift: Vec<SlotView>,
    /// (off-duty regular, reliever covering them)
    pub off_duty: Vec<(String, String)>,
}

impl Roster {
    pub fn status_map(&self) -> HashMap<(NaiveDate, WorkerId), Status> {
        self.entries
            .iter()
            .map(|e| ((e.date, e.worker_id), e.status))
            .collect()
    }

    /// Presentation view: one row per date with the people filling each shift.
    pub fn day_views(&self) -> Vec<DayView> {
        let names: HashMap<WorkerId, &str> = self
            .config
            .workers
            .iter()
            .map(|w| (w.id, w.name.as_str()))
            .collect();
        let name = |id: WorkerId| names.get(&id).copied().unwrap_or("?").to_string();

        let mut dates: Vec<NaiveDate> = self.entries.iter().map(|e| e.date).collect();
        dates.sort();
        dates.dedup();

        let status = self.status_map();
        let mut relief_for: HashMap<(NaiveDate, WorkerId), WorkerId> = HashMap::new();
        for e in &self.entries {
            if let Status::Relief { covers, .. } = e.status {
                relief_for.insert((e.date, covers), e.worker_id);
            }
        }

        let mut views = Vec::with_capacity(dates.len());
        for date in dates {
            let mut day_shift = Vec::new();
            let mut night_shift = Vec::new();
            let mut off_duty = Vec::new();
            for w in self
                .config
                .workers
                .iter()
                .filter(|w| w.kind == WorkerKind::Regular)
            {
                let st = status.get(&(date, w.id));
                let slot_shift = match st {
                    Some(Status::Work { shift }) => *shift,
                    _ => w.shift_on(date).unwrap_or(Shift::Day),
                };
                let slot = match st {
                    Some(Status::Off) => {
                        let reliever = relief_for
                            .get(&(date, w.id))
                            .map(|r| name(*r))
                            .unwrap_or_else(|| "UNCOVERED".to_string());
                        off_duty.push((name(w.id), reliever.clone()));
                        SlotView {
                            worker: reliever,
                            covering: Some(name(w.id)),
                        }
                    }
                    _ => SlotView {
                        worker: name(w.id),
                        covering: None,
                    },
                };
                match slot_shift {
                    Shift::Day => day_shift.push(slot),
                    Shift::Night => night_shift.push(slot),
                }
            }
            views.push(DayView {
                date,
                weekday: date.weekday().to_string(),
                day_shift,
                night_shift,
                off_duty,
            });
        }
        views
    }
}
