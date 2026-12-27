//! All database code of Essorun is in this crate (decision 0010).
//!
//! - [`daemon`]: projects, sessions, messages and the history on one machine.
//!
//! Changes that belong together are saved in one transaction. An upload reserves
//! space before it writes any bytes, and a message takes ownership of all its
//! files in the transaction that saves the message.

pub mod daemon;
mod file;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What can go wrong. The texts never hold anything from a session, so they may
/// be written to a log.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "the database was made by a newer version of Essorun. Install that version, or a newer one"
    )]
    TooNew,
    #[error("the database could not be opened: {0}")]
    Open(#[source] std::io::Error),
    #[error("the disk is full, so nothing can be saved. Free some space and try again")]
    Full,
    #[error("the database did not work: {0}")]
    Database(#[source] rusqlite::Error),
    /// The reason is left out, because it could quote the text.
    #[error("something in the database cannot be read")]
    Unreadable,
    #[error("the message is not in the state that this step needs")]
    WrongStep,
    #[error("{0}")]
    Attachment(String),
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DiskFull) => Self::Full,
            _ => Self::Database(error),
        }
    }
}

impl Error {
    pub fn is_full(&self) -> bool {
        matches!(self, Self::Full)
    }

    /// The same step can work later, for example when the disk has space again.
    pub fn is_temporary(&self) -> bool {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked, SystemIoFailure};
        match self {
            Self::Full => true,
            Self::Database(error) => matches!(
                error.sqlite_error_code(),
                Some(DatabaseBusy | DatabaseLocked | SystemIoFailure)
            ),
            _ => false,
        }
    }
}
