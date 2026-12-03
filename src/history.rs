//! SQLite persistence of generated schedules and history-derived fairness inputs.

use std::collections::HashMap;
use std::path::Path;

use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension};

use crate::config::Config;
use crate::error::{Result, SchedulerError};
use crate::fairness;
use crate::models::{Roster, Shift, Status, WorkerId};

/// What previous months tell the optimizer.  Always secondary to this month's
/// mandatory constraints: it only enters the objective (priority 7).
#[derive(Debug, Clone, Default)]
pub struct HistoryProfile {
    pub months_considered: u32,
    /// Sum of unfulfilled off days per regular worker over the window.
    pub unfulfilled_regular: HashMap<WorkerId, u32>,
    /// Relief assignments per reliever over the window.
    pub relief_load: HashMap<WorkerId, u32>,
    /// Shift each reliever covered on the last day of the previous month.
    pub prev_last_shift: HashMap<WorkerId, Shift>,
}

#[derive(Debug, Clone)]
pub struct ScheduleRow {
    pub year: i32,
    pub month: u32,
    pub created_at: String,
    pub hard_constraints_ok: bool,
    pub objective: f64,
    pub solve_millis: i64,
}

#[derive(Debug, Clone)]
pub struct WorkerHistoryRow {
    pub year: i32,
    pub month: u32,
    pub name: String,
    pub kind: String,
    pub requested_off: u32,
    pub actual_off: u32,
    pub unfulfilled: u32,
    pub working_days: u32,
    pub day_shifts: u32,
    pub night_shifts: u32,
    pub relief_day: u32,
    pub relief_night: u32,
    pub shift_switches: u32,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS schedules (
    year INTEGER NOT NULL,
    month INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    seed INTEGER,
    hard_constraints_ok INTEGER NOT NULL,
    objective REAL NOT NULL,
    solve_millis INTEGER NOT NULL,
    variables INTEGER NOT NULL,
    constraints INTEGER NOT NULL,
    report_json TEXT NOT NULL,
    roster_json TEXT NOT NULL,
    PRIMARY KEY (year, month)
);
CREATE TABLE IF NOT EXISTS worker_stats (
    year INTEGER NOT NULL,
    month INTEGER NOT NULL,
    worker_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    requested_off INTEGER NOT NULL,
    actual_off INTEGER NOT NULL,
    unfulfilled INTEGER NOT NULL,
    working_days INTEGER NOT NULL,
    day_shifts INTEGER NOT NULL,
    night_shifts INTEGER NOT NULL,
    relief_day INTEGER NOT NULL,
    relief_night INTEGER NOT NULL,
    shift_switches INTEGER NOT NULL,
    PRIMARY KEY (year, month, worker_id),
    FOREIGN KEY (year, month) REFERENCES schedules (year, month) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS daily_entries (
    year INTEGER NOT NULL,
    month INTEGER NOT NULL,
    date TEXT NOT NULL,
    worker_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    shift TEXT,
    covers_worker_id INTEGER,
    PRIMARY KEY (date, worker_id),
    FOREIGN KEY (year, month) REFERENCES schedules (year, month) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS unfulfilled_requests (
    year INTEGER NOT NULL,
    month INTEGER NOT NULL,
    worker_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    requested INTEGER NOT NULL,
    allocated INTEGER NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (year, month, worker_id),
    FOREIGN KEY (year, month) REFERENCES schedules (year, month) ON DELETE CASCADE
);
";

pub struct HistoryStore {
    conn: Connection,
}

fn month_key(year: i32, month: u32) -> i64 {
    i64::from(year) * 12 + i64::from(month) - 1
}

impl HistoryStore {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    pub fn schedule_exists(&self, year: i32, month: u32) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM schedules WHERE year = ?1 AND month = ?2",
            params![year, month],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// Store a roster atomically.  Fails with `AlreadyExists` unless `replace`.
    /// Replacing deletes the old month (children cascade) in the same transaction,
    /// so other months' history is never touched.  The `(date, worker_id)` primary
    /// key rejects duplicate records.
    pub fn save_schedule(&mut self, roster: &Roster, replace: bool) -> Result<()> {
        let report = roster
            .report
            .as_ref()
            .ok_or_else(|| SchedulerError::Internal("roster has no report to store".into()))?;
        if !replace && self.schedule_exists(roster.year, roster.month)? {
            return Err(SchedulerError::AlreadyExists {
                year: roster.year,
                month: roster.month,
            });
        }
        let (workers, _) = fairness::summarize(&roster.config, roster);
        let roster_json = serde_json::to_string(roster)?;
        let report_json = serde_json::to_string(report)?;
        let created_at = chrono::Utc::now().to_rfc3339();

        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM schedules WHERE year = ?1 AND month = ?2",
            params![roster.year, roster.month],
        )?;
        tx.execute(
            "INSERT INTO schedules (year, month, created_at, seed, hard_constraints_ok, objective,
                 solve_millis, variables, constraints, report_json, roster_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                roster.year,
                roster.month,
                created_at,
                roster.seed.map(|s| s as i64),
                report.hard_constraints_satisfied,
                report.objective_total,
                report.solver.solve_millis as i64,
                report.solver.variables as i64,
                report.solver.constraints as i64,
                report_json,
                roster_json,
            ],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO daily_entries (year, month, date, worker_id, kind, shift, covers_worker_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for e in &roster.entries {
                let (kind, shift, covers): (&str, Option<&str>, Option<u32>) = match e.status {
                    Status::Work { shift } => ("work", Some(shift.label()), None),
                    Status::Off => ("off", None, None),
                    Status::Relief { shift, covers } => ("relief", Some(shift.label()), Some(covers)),
                    Status::Standby => ("standby", None, None),
                };
                stmt.execute(params![
                    roster.year,
                    roster.month,
                    e.date.format("%Y-%m-%d").to_string(),
                    e.worker_id,
                    kind,
                    shift,
                    covers
                ])?;
            }
        }
        {
            let mut stmt = tx.prepare(
                "INSERT INTO worker_stats (year, month, worker_id, name, kind, requested_off, actual_off,
                     unfulfilled, working_days, day_shifts, night_shifts, relief_day, relief_night, shift_switches)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            for w in &workers {
                stmt.execute(params![
                    roster.year,
                    roster.month,
                    w.id,
                    w.name,
                    w.kind.label(),
                    w.requested_off,
                    w.actual_off,
                    w.unfulfilled,
                    w.working_days,
                    w.day_shifts,
                    w.night_shifts,
                    w.relief_day,
                    w.relief_night,
                    w.shift_switches
                ])?;
            }
        }
        {
            let mut stmt = tx.prepare(
                "INSERT INTO unfulfilled_requests (year, month, worker_id, kind, requested, allocated, reason)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for u in &report.unfulfilled_requests {
                stmt.execute(params![
                    roster.year,
                    roster.month,
                    u.worker_id,
                    u.kind.label(),
                    u.requested,
                    u.allocated,
                    u.reason
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_roster(&self, year: i32, month: u32) -> Result<Option<Roster>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT roster_json FROM schedules WHERE year = ?1 AND month = ?2",
                params![year, month],
                |r| r.get(0),
            )
            .optional()?;
        match json {
            Some(j) => Ok(Some(serde_json::from_str(&j)?)),
            None => Ok(None),
        }
    }

    pub fn list_schedules(&self) -> Result<Vec<ScheduleRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT year, month, created_at, hard_constraints_ok, objective, solve_millis
             FROM schedules ORDER BY year, month",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ScheduleRow {
                year: r.get(0)?,
                month: r.get(1)?,
                created_at: r.get(2)?,
                hard_constraints_ok: r.get(3)?,
                objective: r.get(4)?,
                solve_millis: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn worker_history(&self, worker_id: WorkerId) -> Result<Vec<WorkerHistoryRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT year, month, name, kind, requested_off, actual_off, unfulfilled, working_days,
                    day_shifts, night_shifts, relief_day, relief_night, shift_switches
             FROM worker_stats WHERE worker_id = ?1 ORDER BY year, month",
        )?;
        let rows = stmt.query_map(params![worker_id], |r| {
            Ok(WorkerHistoryRow {
                year: r.get(0)?,
                month: r.get(1)?,
                name: r.get(2)?,
                kind: r.get(3)?,
                requested_off: r.get(4)?,
                actual_off: r.get(5)?,
                unfulfilled: r.get(6)?,
                working_days: r.get(7)?,
                day_shifts: r.get(8)?,
                night_shifts: r.get(9)?,
                relief_day: r.get(10)?,
                relief_night: r.get(11)?,
                shift_switches: r.get(12)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// History window strictly before the month being generated.
    pub fn profile_for(&self, cfg: &Config) -> Result<HistoryProfile> {
        let target = month_key(cfg.year, cfg.month);
        let from = target - i64::from(cfg.settings.history_months);
        let mut profile = HistoryProfile::default();

        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM schedules WHERE (year * 12 + month - 1) >= ?1 AND (year * 12 + month - 1) < ?2",
            params![from, target],
            |r| r.get(0),
        )?;
        profile.months_considered = n as u32;

        {
            let mut stmt = self.conn.prepare(
                "SELECT worker_id, SUM(unfulfilled) FROM worker_stats
                 WHERE kind = 'regular' AND (year * 12 + month - 1) >= ?1 AND (year * 12 + month - 1) < ?2
                 GROUP BY worker_id",
            )?;
            let rows = stmt.query_map(params![from, target], |r| {
                Ok((r.get::<_, u32>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (id, sum) = row?;
                profile.unfulfilled_regular.insert(id, sum.max(0) as u32);
            }
        }
        {
            let mut stmt = self.conn.prepare(
                "SELECT worker_id, SUM(relief_day + relief_night) FROM worker_stats
                 WHERE kind = 'reliever' AND (year * 12 + month - 1) >= ?1 AND (year * 12 + month - 1) < ?2
                 GROUP BY worker_id",
            )?;
            let rows = stmt.query_map(params![from, target], |r| {
                Ok((r.get::<_, u32>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (id, sum) = row?;
                profile.relief_load.insert(id, sum.max(0) as u32);
            }
        }
        if let Some(prev_last) = NaiveDate::from_ymd_opt(cfg.year, cfg.month, 1).and_then(|d| d.pred_opt()) {
            let mut stmt = self.conn.prepare(
                "SELECT worker_id, shift FROM daily_entries WHERE date = ?1 AND kind = 'relief'",
            )?;
            let rows = stmt.query_map(params![prev_last.format("%Y-%m-%d").to_string()], |r| {
                Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, shift) = row?;
                if let Ok(s) = shift.parse::<Shift>() {
                    profile.prev_last_shift.insert(id, s);
                }
            }
        }
        Ok(profile)
    }
}
