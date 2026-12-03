//! Command-line front end.  Contains no scheduling logic.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use tracing_subscriber::EnvFilter;

use workforce_scheduler::config::{self, OptimizerKind};
use workforce_scheduler::diagnostics;
use workforce_scheduler::exporters::{self, csv_export, excel_export};
use workforce_scheduler::history::HistoryStore;
use workforce_scheduler::models::Roster;
use workforce_scheduler::scheduler::{self, Outcome};
use workforce_scheduler::validator;

#[derive(Parser)]
#[command(name = "workforce-scheduler", version, about = "Fair, constraint-optimised monthly rosters with relievers")]
struct Cli {
    /// Verbose logging (same as RUST_LOG=debug).
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum ExportFormat {
    Csv,
    #[value(alias = "xlsx")]
    Excel,
    Both,
}

#[derive(Clone, Copy, ValueEnum)]
enum OptimizerArg {
    Heuristic,
    Milp,
}

#[derive(Subcommand)]
enum Command {
    /// Generate a monthly roster from a JSON configuration.
    Generate {
        #[arg(long)]
        config: PathBuf,
        #[arg(short, long, default_value = "output")]
        output_dir: PathBuf,
        #[arg(long, default_value = "workforce.db")]
        db: PathBuf,
        /// Seed for reproducible tie-breaking (overrides settings.random_seed).
        #[arg(long)]
        seed: Option<u64>,
        /// Overwrite an already stored schedule for the same month.
        #[arg(long)]
        replace: bool,
        /// Do not write to the history database.
        #[arg(long)]
        no_save: bool,
        /// Also export the roster right away.
        #[arg(long, value_enum)]
        export: Option<ExportFormat>,
        /// Override settings.optimizer (default heuristic; milp is slow on big rosters).
        #[arg(long, value_enum)]
        optimizer: Option<OptimizerArg>,
    },
    /// Independently validate a roster JSON file.
    Validate {
        #[arg(long)]
        file: PathBuf,
        /// Use this configuration instead of the one embedded in the roster.
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Export a stored roster to CSV and/or Excel.
    Export {
        #[arg(long)]
        month: u32,
        #[arg(long)]
        year: i32,
        #[arg(long, value_enum)]
        format: ExportFormat,
        #[arg(short, long, default_value = "output")]
        output_dir: PathBuf,
        #[arg(long, default_value = "workforce.db")]
        db: PathBuf,
    },
    /// Show stored history (all months, or one worker).
    History {
        #[arg(long)]
        worker: Option<u32>,
        #[arg(long, default_value = "workforce.db")]
        db: PathBuf,
    },
    /// Capacity table and validation for a stored roster.
    Diagnostics {
        #[arg(long)]
        month: u32,
        #[arg(long)]
        year: i32,
        #[arg(long, default_value = "workforce.db")]
        db: PathBuf,
    },
}

fn init_logging(verbose: bool) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(if verbose { "debug" } else { "info" }));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

fn export(roster: &Roster, format: ExportFormat, dir: &Path) -> Result<()> {
    let check = validator::validate(&roster.config, roster);
    if !check.valid {
        for v in &check.violations {
            eprintln!("  ! {v}");
        }
        bail!("refusing to export a roster that fails validation");
    }
    if matches!(format, ExportFormat::Csv | ExportFormat::Both) {
        for p in csv_export::export_csv(roster, dir)? {
            println!("wrote {}", p.display());
        }
    }
    if matches!(format, ExportFormat::Excel | ExportFormat::Both) {
        let path = dir.join(format!("roster_{:04}_{:02}.xlsx", roster.year, roster.month));
        excel_export::export_excel(roster, &path)?;
        println!("wrote {}", path.display());
    }
    Ok(())
}

fn print_report(roster: &Roster) {
    if let Some(rep) = &roster.report {
        println!(
            "\nHard constraints satisfied: {}",
            if rep.hard_constraints_satisfied { "yes" } else { "NO" }
        );
        println!("Unfulfilled flexible off-duty requests: {}", rep.unfulfilled_requests.len());
        for u in &rep.unfulfilled_requests {
            println!("  - {} ({}): requested {}, allocated {} ({})", u.name, u.kind, u.requested, u.allocated, u.reason);
        }
        let f = &rep.fairness;
        println!(
            "Regular off days min/max/mean: {:.0}/{:.0}/{:.2}   Reliever load spread: {:.0}   Reliever shift switches: {}",
            f.regular_off.min, f.regular_off.max, f.regular_off.mean, f.reliever_load_spread, f.total_reliever_switches
        );
        println!(
            "Objective: {:.3}   Solver: {} ({} vars, {} constraints, {} ms)",
            rep.objective_total, rep.solver.backend, rep.solver.variables, rep.solver.constraints, rep.solver.solve_millis
        );
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Generate { config: config_path, output_dir, db, seed, replace, no_save, export: fmt, optimizer } => {
            let mut cfg = config::load(&config_path)?;
            match optimizer {
                Some(OptimizerArg::Heuristic) => cfg.settings.optimizer = OptimizerKind::Heuristic,
                Some(OptimizerArg::Milp) => cfg.settings.optimizer = OptimizerKind::Milp,
                None => {}
            }
            let mut store = if no_save { None } else { Some(HistoryStore::open(&db)?) };
            if let Some(s) = &store {
                if !replace && s.schedule_exists(cfg.year, cfg.month)? {
                    bail!(
                        "a schedule for {}-{:02} is already stored in {}; use --replace to overwrite it",
                        cfg.year,
                        cfg.month,
                        db.display()
                    );
                }
            }
            let profile = match &store {
                Some(s) => s.profile_for(&cfg)?,
                None => Default::default(),
            };
            std::fs::create_dir_all(&output_dir)?;
            match scheduler::generate(&cfg, &profile, seed)? {
                Outcome::Infeasible(report) => {
                    eprintln!("{report}");
                    let path = output_dir.join(format!("infeasible_{:04}_{:02}.txt", cfg.year, cfg.month));
                    std::fs::write(&path, report.to_string())?;
                    eprintln!("conflict report written to {}", path.display());
                    Ok(ExitCode::from(2))
                }
                Outcome::Scheduled(roster) => {
                    let path = output_dir.join(format!("roster_{:04}_{:02}.json", roster.year, roster.month));
                    std::fs::write(&path, serde_json::to_string_pretty(&*roster)?)
                        .with_context(|| format!("writing {}", path.display()))?;
                    if let Some(s) = store.as_mut() {
                        s.save_schedule(&roster, replace)?;
                    }
                    println!("{}", exporters::render_text_roster(&roster));
                    print_report(&roster);
                    println!("\nroster written to {}", path.display());
                    if let Some(f) = fmt {
                        export(&roster, f, &output_dir)?;
                    }
                    Ok(ExitCode::SUCCESS)
                }
            }
        }
        Command::Validate { file, config: cfg_path } => {
            let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
            let roster: Roster = serde_json::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
            let cfg = match cfg_path {
                Some(p) => config::load(&p)?,
                None => roster.config.clone(),
            };
            let report = validator::validate(&cfg, &roster);
            if report.valid {
                println!("VALID: all checks passed ({} entries)", roster.entries.len());
                Ok(ExitCode::SUCCESS)
            } else {
                println!("INVALID: {} violation(s)", report.violations.len());
                for v in &report.violations {
                    println!("  - {v}");
                }
                Ok(ExitCode::from(3))
            }
        }
        Command::Export { month, year, format, output_dir, db } => {
            let store = HistoryStore::open(&db)?;
            let roster = store
                .load_roster(year, month)?
                .with_context(|| format!("no stored schedule for {year}-{month:02} in {}", db.display()))?;
            export(&roster, format, &output_dir)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::History { worker, db } => {
            let store = HistoryStore::open(&db)?;
            match worker {
                Some(id) => {
                    let rows = store.worker_history(id)?;
                    if rows.is_empty() {
                        println!("no history for worker {id}");
                    }
                    for r in rows {
                        println!(
                            "{}-{:02} {} ({}): off {}/{} requested (unfulfilled {}), worked {} days (day {}, night {}), relief day/night {}/{}, switches {}",
                            r.year, r.month, r.name, r.kind, r.actual_off, r.requested_off, r.unfulfilled,
                            r.working_days, r.day_shifts, r.night_shifts, r.relief_day, r.relief_night, r.shift_switches
                        );
                    }
                }
                None => {
                    for s in store.list_schedules()? {
                        println!(
                            "{}-{:02}  created {}  hard constraints ok: {}  objective {:.3}  solve {} ms",
                            s.year, s.month, s.created_at, s.hard_constraints_ok, s.objective, s.solve_millis
                        );
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Diagnostics { month, year, db } => {
            let store = HistoryStore::open(&db)?;
            let roster = store
                .load_roster(year, month)?
                .with_context(|| format!("no stored schedule for {year}-{month:02} in {}", db.display()))?;
            let d = diagnostics::diagnose(&roster);
            print!("{d}");
            Ok(if d.validation.valid { ExitCode::SUCCESS } else { ExitCode::from(3) })
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_logging(cli.verbose);
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}
