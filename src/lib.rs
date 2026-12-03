//! Workforce off-duty and reliever scheduling.
//!
//! The scheduling logic (`config`, `constraints`, `optimizer`, `scheduler`,
//! `validator`, `fairness`, `diagnostics`) is independent of the CLI and of the
//! export formats (`exporters`).  `history` persists results in SQLite.

// The MILP model is index-heavy (variable matrices addressed by worker/day/shift);
// iterator rewrites of those loops would obscure the constraint formulas.
#![allow(clippy::needless_range_loop, clippy::too_many_arguments)]

pub mod config;
pub mod constraints;
pub mod diagnostics;
pub mod error;
pub mod exporters;
pub mod fairness;
pub mod heuristic;
pub mod history;
pub mod models;
pub mod optimizer;
pub mod scheduler;
pub mod validator;

pub use error::{Result, SchedulerError};
