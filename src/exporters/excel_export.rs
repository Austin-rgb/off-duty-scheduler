//! Excel export with four worksheets: Monthly Roster, Worker Summary,
//! Reliever Summary, Scheduling Report.

use std::path::Path;

use rust_xlsxwriter::{Format, Workbook, Worksheet};

use crate::error::Result;
use crate::exporters::{dates_text, report_rows, slots_text};
use crate::fairness;
use crate::models::Roster;

enum Cell {
    Text(String),
    Num(f64),
}

impl From<&str> for Cell {
    fn from(s: &str) -> Self {
        Cell::Text(s.to_string())
    }
}
impl From<String> for Cell {
    fn from(s: String) -> Self {
        Cell::Text(s)
    }
}
impl From<u32> for Cell {
    fn from(n: u32) -> Self {
        Cell::Num(f64::from(n))
    }
}

fn write_table(
    ws: &mut Worksheet,
    heads: &[&str],
    widths: &[f64],
    rows: &[Vec<Cell>],
    bold: &Format,
) -> Result<()> {
    for (c, h) in heads.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *h, bold)?;
        if let Some(w) = widths.get(c) {
            ws.set_column_width(c as u16, *w)?;
        }
    }
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let (rr, cc) = ((r + 1) as u32, c as u16);
            match cell {
                Cell::Text(t) => {
                    ws.write_string(rr, cc, t.clone())?;
                }
                Cell::Num(n) => {
                    ws.write_number(rr, cc, *n)?;
                }
            }
        }
    }
    ws.set_freeze_panes(1, 0)?;
    Ok(())
}

pub fn export_excel(roster: &Roster, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let bold = Format::new().set_bold();
    let mut wb = Workbook::new();

    // Monthly Roster
    {
        let rows: Vec<Vec<Cell>> = roster
            .day_views()
            .into_iter()
            .map(|v| {
                let off: Vec<String> = v.off_duty.iter().map(|(w, _)| w.clone()).collect();
                let rel: Vec<String> = v.off_duty.iter().map(|(w, r)| format!("{r} for {w}")).collect();
                vec![
                    Cell::from(v.date.format("%Y-%m-%d").to_string()),
                    Cell::from(v.weekday.clone()),
                    Cell::from(slots_text(&v.day_shift)),
                    Cell::from(slots_text(&v.night_shift)),
                    Cell::from(off.join("; ")),
                    Cell::from(rel.join("; ")),
                ]
            })
            .collect();
        let ws = wb.add_worksheet();
        ws.set_name("Monthly Roster")?;
        write_table(
            ws,
            &["Date", "Day of week", "Day shift", "Night shift", "Off-duty workers", "Relievers covering"],
            &[12.0, 12.0, 42.0, 42.0, 28.0, 36.0],
            &rows,
            &bold,
        )?;
    }

    let (workers, relievers) = fairness::summarize(&roster.config, roster);

    // Worker Summary
    {
        let rows: Vec<Vec<Cell>> = workers
            .iter()
            .map(|s| {
                vec![
                    Cell::from(s.id),
                    Cell::from(s.name.clone()),
                    Cell::from(s.kind.label()),
                    Cell::from(s.requested_off),
                    Cell::from(s.actual_off),
                    Cell::from(dates_text(&s.mandatory_off_dates)),
                    Cell::from(dates_text(&s.off_dates)),
                    Cell::from(s.day_shifts),
                    Cell::from(s.night_shifts),
                    Cell::from(s.working_days),
                    Cell::from(s.hours_worked),
                    Cell::from(s.shift_switches),
                ]
            })
            .collect();
        let ws = wb.add_worksheet();
        ws.set_name("Worker Summary")?;
        write_table(
            ws,
            &[
                "ID", "Name", "Type", "Requested off", "Actual off", "Mandatory off dates", "Off dates",
                "Day shifts", "Night shifts", "Working days", "Hours worked", "Shift switches",
            ],
            &[6.0, 14.0, 10.0, 14.0, 12.0, 30.0, 40.0, 12.0, 12.0, 13.0, 13.0, 14.0],
            &rows,
            &bold,
        )?;
    }

    // Reliever Summary
    {
        let rows: Vec<Vec<Cell>> = relievers
            .iter()
            .map(|r| {
                vec![
                    Cell::from(r.id),
                    Cell::from(r.name.clone()),
                    Cell::from(r.working_days),
                    Cell::from(r.standby_days),
                    Cell::from(r.off_days),
                    Cell::from(r.requested_off),
                    Cell::from(r.relief_day),
                    Cell::from(r.relief_night),
                    Cell::from(r.total_relief),
                    Cell::from(r.shift_switches),
                ]
            })
            .collect();
        let ws = wb.add_worksheet();
        ws.set_name("Reliever Summary")?;
        write_table(
            ws,
            &[
                "ID", "Name", "Working days (relief)", "Standby days", "Off days", "Requested off",
                "Day-shift relief", "Night-shift relief", "Total relief", "Shift switches",
            ],
            &[6.0, 14.0, 20.0, 14.0, 10.0, 14.0, 16.0, 17.0, 13.0, 14.0],
            &rows,
            &bold,
        )?;
    }

    // Scheduling Report
    {
        let rows: Vec<Vec<Cell>> = report_rows(roster)
            .into_iter()
            .map(|(k, v)| vec![Cell::from(k), Cell::from(v)])
            .collect();
        let ws = wb.add_worksheet();
        ws.set_name("Scheduling Report")?;
        write_table(ws, &["Item", "Value"], &[48.0, 110.0], &rows, &bold)?;
    }

    wb.save(path)?;
    Ok(())
}
