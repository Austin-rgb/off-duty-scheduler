//! Output formats.  Exporters only read a `Roster`; they never schedule.

pub mod csv_export;
pub mod excel_export;

use std::fmt::Write as _;

use crate::models::{Roster, SlotView};

pub(crate) fn slots_text(slots: &[SlotView]) -> String {
    slots
        .iter()
        .map(|s| match &s.covering {
            Some(c) => format!("{} (covering {c})", s.worker),
            None => s.worker.clone(),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn dates_text(dates: &[chrono::NaiveDate]) -> String {
    dates
        .iter()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Key/value rows of the scheduling report, shared by CSV and Excel.
pub(crate) fn report_rows(roster: &Roster) -> Vec<(String, String)> {
    let Some(rep) = &roster.report else {
        return vec![("Report".into(), "not available for this roster".into())];
    };
    let mut rows: Vec<(String, String)> = Vec::new();
    let yn = |b: bool| (if b { "yes" } else { "no" }).to_string();
    rows.push(("Month".into(), format!("{}-{:02}", roster.year, roster.month)));
    rows.push(("All hard constraints satisfied".into(), yn(rep.hard_constraints_satisfied)));
    rows.push(("Violations".into(), rep.violations.len().to_string()));
    for v in &rep.violations {
        rows.push(("Violation".into(), v.clone()));
    }
    rows.push((
        "Unfulfilled flexible off-duty requests".into(),
        rep.unfulfilled_requests.len().to_string(),
    ));
    for u in &rep.unfulfilled_requests {
        rows.push((
            "Unfulfilled request".into(),
            format!(
                "{} ({}): requested {}, allocated {} - {}",
                u.name, u.kind, u.requested, u.allocated, u.reason
            ),
        ));
    }
    rows.push((
        "Infeasible mandatory requests".into(),
        rep.infeasible_mandatory.len().to_string(),
    ));
    for c in &rep.infeasible_mandatory {
        rows.push(("Mandatory conflict".into(), c.message.clone()));
    }
    rows.push((
        "Reliever shortage dates (no spare reliever)".into(),
        rep.reliever_shortages.len().to_string(),
    ));
    for s in &rep.reliever_shortages {
        rows.push((
            "Reliever shortage".into(),
            format!(
                "{}: {} regular(s) off, {} reliever(s) available",
                s.date, s.regulars_off, s.relievers_available
            ),
        ));
    }
    let f = &rep.fairness;
    rows.push((
        "Regular off days (min / max / mean / std dev)".into(),
        format!(
            "{:.0} / {:.0} / {:.2} / {:.2}",
            f.regular_off.min, f.regular_off.max, f.regular_off.mean, f.regular_off.std_dev
        ),
    ));
    rows.push(("Regular off-day Jain index".into(), format!("{:.4}", f.regular_off_jain_index)));
    rows.push((
        "Reliever relief load (min / max / mean / std dev)".into(),
        format!(
            "{:.0} / {:.0} / {:.2} / {:.2}",
            f.reliever_load.min, f.reliever_load.max, f.reliever_load.mean, f.reliever_load.std_dev
        ),
    ));
    rows.push(("Reliever load spread (max - min)".into(), format!("{:.0}", f.reliever_load_spread)));
    rows.push(("Total reliever shift switches".into(), f.total_reliever_switches.to_string()));
    rows.push(("Unmet regular off days".into(), f.unmet_regular_off_days.to_string()));
    rows.push(("Unmet reliever off days".into(), f.unmet_reliever_off_days.to_string()));
    rows.push(("Objective value (total)".into(), format!("{:.3}", rep.objective_total)));
    for (k, v) in &rep.objective_breakdown {
        rows.push((format!("Objective: {k}"), format!("{v:.3}")));
    }
    rows.push(("Solver".into(), rep.solver.backend.clone()));
    rows.push(("Model size".into(), format!("{} variables, {} constraints", rep.solver.variables, rep.solver.constraints)));
    rows.push(("Solve time (ms)".into(), rep.solver.solve_millis.to_string()));
    rows.push((
        "Random seed".into(),
        rep.solver.seed.map(|s| s.to_string()).unwrap_or_else(|| "none".into()),
    ));
    rows
}

/// Plain-text monthly roster for the terminal.
pub fn render_text_roster(roster: &Roster) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Roster {}-{:02}", roster.year, roster.month);
    let _ = writeln!(out, "{:<11} {:<4} | {:<46} | {:<46} | Off duty (covered by)", "Date", "Day", "Day shift", "Night shift");
    let _ = writeln!(out, "{}", "-".repeat(150));
    for v in roster.day_views() {
        let off = v
            .off_duty
            .iter()
            .map(|(w, r)| format!("{w} <- {r}"))
            .collect::<Vec<_>>()
            .join("; ");
        let _ = writeln!(
            out,
            "{:<11} {:<4} | {:<46} | {:<46} | {}",
            v.date.format("%Y-%m-%d").to_string(),
            v.weekday,
            slots_text(&v.day_shift),
            slots_text(&v.night_shift),
            off
        );
    }
    out
}
