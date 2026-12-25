//! All database code of Essorun is in this crate (decision 0010).
//!
//! - [`daemon`]: projects, sessions, messages and the history on one machine.
//!
//! Every function that changes something is one transaction: it is saved
//! completely or not at all.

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
    #[error("the database did not work: {0}")]
    Database(#[from] rusqlite::Error),
    /// The reason is left out, because it could quote the text.
    #[error("something in the database cannot be read")]
    Unreadable,
    #[error("the message is not in the state that this step needs")]
    WrongStep,
}

impl Error {
    pub fn is_full(&self) -> bool {
        self.code() == Some(rusqlite::ErrorCode::DiskFull)
    }

    /// The same step can work later, for example when the disk has space again.
    pub fn is_temporary(&self) -> bool {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked, DiskFull, SystemIoFailure};
        matches!(
            self.code(),
            Some(DiskFull | DatabaseBusy | DatabaseLocked | SystemIoFailure)
        )
    }

    fn code(&self) -> Option<rusqlite::ErrorCode> {
        match self {
            Self::Database(error) => error.sqlite_error_code(),
            _ => None,
        }
    }
}
