//! The error every command returns. `code` is stable for the UI to branch on;
//! `message` is written for the user: the cause and, where there is one, the fix.

use serde::Serialize;
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ErrorCode {
    Db,
    Io,
    NotFound,
    NoEngagement,
    NameTaken,
    Invalid,
    /// ENG-03: adding in-scope rules needs the authorization confirmed again.
    AttestationRequired,
    ConfirmMismatch,
    /// The engagement's database failed its integrity check and is open read-only (NFR-R3).
    ReadOnly,
    /// Something the webview sent is larger than the core accepts (`limits`).
    TooLarge,
    /// A run cannot start: scope check 1, the tool check, or a run already active (SCOPE-08).
    RunBlocked,
    /// A network call was refused because its privacy switch is off (SET-08).
    PrivacyOff,
    /// A feature that this build does not have: no endpoint, key or service is set up for it.
    NotConfigured,
    /// The terms of use have not been accepted (PRD 15.3).
    TermsNotAccepted,
    /// The same kind of action is already going (a key test), or a run holds what it needs.
    Busy,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> AppError {
        AppError { code, message: message.into() }
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AppError {}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        if let rusqlite::Error::SqliteFailure(f, _) = &e
            && f.code == rusqlite::ErrorCode::ReadOnly
        {
            return AppError::new(
                ErrorCode::ReadOnly,
                "This engagement is open read-only because its database failed an integrity check, so nothing can be changed. See the notice at the top of the window for how to recover.",
            );
        }
        AppError::new(ErrorCode::Db, format!("Database error: {e}"))
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::new(ErrorCode::Io, format!("File error: {e}"))
    }
}
