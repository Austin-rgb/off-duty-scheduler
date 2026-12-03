//! Crate-wide error type.

use thiserror::Error;

fn bullets(items: &[String]) -> String {
    items.iter().map(|s| format!("\n  - {s}")).collect()
}

#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("invalid configuration:{}", bullets(.0))]
    InvalidConfig(Vec<String>),
    #[error("generated roster failed independent validation:{}", bullets(.0))]
    ValidationFailed(Vec<String>),
    #[error("solver error: {0}")]
    Solver(String),
    #[error("internal error: {0}")]
    Internal(String),
    #[error("a schedule for {year}-{month:02} is already stored (use --replace to overwrite it)")]
    AlreadyExists { year: i32, month: u32 },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("CSV error: {0}")]
    Csv(#[from] csv::Error),
    #[error("Excel error: {0}")]
    Excel(#[from] rust_xlsxwriter::XlsxError),
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
}

pub type Result<T> = std::result::Result<T, SchedulerError>;
