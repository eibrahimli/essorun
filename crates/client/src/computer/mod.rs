//! Setup, membership and recovery for a computer with a copy of the main keys.
//!
//! Open the computer in a background task. Reads take a snapshot of the locked
//! file. Server mutations are serialized separately. The app supplies choices.
//! Dropping a future never replays a write. A saved change can be checked or
//! explicitly resumed after opening the computer again.

mod membership;
mod pairing;
mod start;
mod vault;
mod wire;

use std::{collections::BTreeMap, io, path::Path};

use essorun_connection::Problem;
use essorun_core::{CannotLock, Refused, id::Id, pairing::Mistyped, recovery::WrongWords};
use serde::{Deserialize, Serialize};

pub use membership::{EditOutcome, Member, Membership, PendingEdit, Removal};
pub use pairing::{AddOffer, ComputerOffer, ComputerWelcome};
pub use start::{
    AddressReview, CheckedRecovery, CheckedStart, RecoveryCheck, StartDraft, StartMode,
    WaitingStart,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the computer's private folder or files are open to other users or are links")]
    PrivateFolder,
    #[error("another Essorun process is using this computer's saved settings")]
    InUse,
    #[error("could not read or save this computer's settings: {0}")]
    Storage(#[from] io::Error),
    #[error("the saved computer file could not be opened or is too large")]
    LockedFile,
    #[error("could not open or save the computer key in the Keychain")]
    Keychain,
    #[error("set up this computer first with essorun setup --server <address>")]
    NotSetUp,
    #[error("this computer is already set up. Use --new-start to replace the list")]
    AlreadySetUp,
    #[error("this computer has saved settings for a different server address")]
    OtherServer,
    #[error("run sudo essorun-server --folder <path> {} on the server and try again", if *first { "first-start" } else { "new-start" })]
    ApprovalNeeded { first: bool },
    #[error("the three recovery words did not match")]
    WrongCheck,
    #[error(transparent)]
    RecoveryWords(#[from] WrongWords),
    #[error("these recovery words do not match the list on the server")]
    WrongRecovery,
    #[error(
        "these recovery words do not match the list on the server. If this is an older backup, run essorun setup --server <address> --new-start"
    )]
    WrongSavedRecovery,
    #[error("the server could not be reached: {0}")]
    Offline(#[source] essorun_connection::Error),
    #[error("the server did not answer: {0}")]
    NoAnswer(#[source] essorun_connection::Error),
    #[error("the server sent an unexpected reply")]
    Protocol,
    #[error("{0}")]
    Version(#[source] essorun_connection::Error),
    #[error("{}", .0.text())]
    Server(Problem),
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    CannotLock(#[from] CannotLock),
    #[error("it is not known whether the server saved this request: {0}")]
    Uncertain(#[source] Box<Error>),
    #[error("the signed list is saved on the server. This computer could not save it: {0}")]
    SavedRemotely(#[source] Box<Error>),
    #[error("the computer is out of the signed list. Pair it again or make a new start")]
    Removed,
    #[error(
        "the server has an older list. Use essorun setup --server <address> --new-start on the computer with the latest list"
    )]
    OlderList,
    #[error("the signed lists differ. Make a new start with the computer that has the latest list")]
    DifferentList,
    #[error(
        "the server did not recognize this computer. Look at the signed list on another computer"
    )]
    UnknownComputer,
    #[error(
        "another device changed the list. Review it and discard the replacement recovery words"
    )]
    WordsDiscarded,
    #[error("finish the saved setup or pairing, or run essorun forget-pending")]
    PendingStart,
    #[error("finish the saved list change, or run essorun forget-pending")]
    PendingEdit,
    #[error("another device changed the list. Review it before trying again")]
    ListChanged,
    #[error("the list changed before this request. Review it and try again")]
    StaleReview,
    #[error("no device or machine has that name or ID")]
    NoSuchMember,
    #[error("more than one device or machine has that name. Use its ID from the list")]
    AmbiguousMember,
    #[error(transparent)]
    PairingCode(#[from] Mistyped),
    #[error("no pending pairing matched that code. Check the code or start pairing again")]
    PairingEnded,
    #[error(
        "the pairing expired. This computer may still be in the list. Check the list on the computer that was adding it"
    )]
    JoinExpired,
    #[error("this computer is paired. Run essorun devices to confirm the list: {0}")]
    PairedUnconfirmed(#[source] Box<Error>),
    #[error(
        "the signed list includes the new member, but the server no longer has the pairing. Remove that member before pairing again"
    )]
    WelcomeExpired,
    #[error("the signed list includes the new member. The welcome could not be verified: {0}")]
    WelcomePending(#[source] Box<Error>),
    #[error(
        "the saved pairing uses another address or name. Run essorun forget-pending to replace it"
    )]
    OtherPairing,
    #[error(
        "this computer has a newer signed list. Use essorun setup --server <address> --new-start"
    )]
    OlderRecovery,
}

impl From<essorun_connection::Error> for Error {
    fn from(error: essorun_connection::Error) -> Self {
        use essorun_connection::Error as Wire;
        match error {
            Wire::Io(_) | Wire::Timeout | Wire::OutcomeUnknown => Self::NoAnswer(error),
            Wire::OlderClient | Wire::OlderServer => Self::Version(error),
            Wire::WrongWords => Self::WrongCheck,
            Wire::Invalid | Wire::NewsFull => Self::Protocol,
        }
    }
}

/// The verified history entries and latest state for one copy of a session.
/// Hashes describe the unlocked text as recorded by the shared core.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenSession {
    pub entries: BTreeMap<u64, [u8; 32]>,
    pub state: Option<SeenItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenItem {
    pub number: u64,
    pub text: [u8; 32],
}

impl From<essorun_core::entry::Seen> for SeenItem {
    fn from(seen: essorun_core::entry::Seen) -> Self {
        Self {
            number: seen.number,
            text: seen.text,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct SessionSeen {
    machine: Id,
    session: Id,
    seen: SeenSession,
}

/// The first part of the host name, for a new computer's suggested name.
pub fn computer_name() -> essorun_core::name::Name {
    let host = nix::unistd::gethostname().unwrap_or_default();
    let host = host.to_string_lossy();
    essorun_core::name::Name::new(host.split('.').next().unwrap_or_default())
        .unwrap_or_else(|_| essorun_core::name::Name::new("Computer").expect("short name"))
}

pub struct Computer {
    vault: vault::Vault,
    switch_to: Option<std::net::SocketAddr>,
}

impl Computer {
    pub fn open(base: impl AsRef<Path>) -> Result<Self, Error> {
        Ok(Self {
            vault: vault::Vault::open(base.as_ref())?,
            switch_to: None,
        })
    }

    pub fn find() -> Result<Self, Error> {
        Self::open(crate::base_folder()?)
    }

    /// Update the values read by the address, pairing and pending getters.
    /// Call this before presenting choices from a long-lived handle.
    pub fn refresh(&mut self) -> Result<(), Error> {
        self.vault.reload()
    }

    /// The saved server address, once setup or pairing has completed.
    pub fn address(&self) -> Option<std::net::SocketAddr> {
        self.vault
            .state
            .active
            .as_ref()
            .map(|profile| profile.address)
    }

    pub fn seen(&self, machine: &Id, session: &Id) -> Option<&SeenSession> {
        self.vault
            .state
            .seen
            .iter()
            .find(|row| row.machine == *machine && row.session == *session)
            .map(|row| &row.seen)
    }

    /// Save a verified history/state position before presenting it to the user.
    pub fn remember(&mut self, machine: &Id, session: &Id, seen: SeenSession) -> Result<(), Error> {
        self.vault.reload()?;
        if self.vault.state.active.is_none() {
            return Err(Error::NotSetUp);
        }
        let mut next = self.vault.state.clone();
        let row = next
            .seen
            .iter_mut()
            .find(|row| row.machine == *machine && row.session == *session);
        if let Some(row) = row {
            for (number, text) in seen.entries {
                if row
                    .seen
                    .entries
                    .insert(number, text)
                    .is_some_and(|old| old != text)
                {
                    return Err(Refused::Conflict(number).into());
                }
            }
            if let Some(state) = seen.state {
                if let Some(old) = row.seen.state {
                    if state.number < old.number {
                        return Err(Refused::Older.into());
                    }
                    if state.number == old.number && state.text != old.text {
                        return Err(Refused::Conflict(state.number).into());
                    }
                }
                row.seen.state = Some(state);
            }
        } else {
            next.seen.push(SessionSeen {
                machine: machine.clone(),
                session: session.clone(),
                seen,
            });
        }
        self.vault.save(next)
    }
}

/// What may remain on the server when a local operation is forgotten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingOperation {
    Start,
    Join,
    Add,
    Remove,
    Words,
}

impl Computer {
    pub fn pending_operation(&self) -> Option<PendingOperation> {
        use vault::{Pending, Purpose};
        self.vault.state.pending.as_ref().map(|one| match one {
            Pending::Start { .. } => PendingOperation::Start,
            Pending::Join(_) => PendingOperation::Join,
            Pending::Edit { purpose, .. } => match purpose {
                Purpose::Add { .. } => PendingOperation::Add,
                Purpose::Remove {
                    new_words: false, ..
                } => PendingOperation::Remove,
                Purpose::Remove {
                    new_words: true, ..
                }
                | Purpose::Words => PendingOperation::Words,
            },
        })
    }

    /// The caller has reviewed the saved operation and confirmed forgetting it.
    /// The revision check prevents discarding a different operation.
    pub fn forget_pending(&mut self) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        if self.vault.state.pending.is_some() {
            let mut next = self.vault.state.clone();
            next.pending = None;
            self.vault.save(next)?;
        }
        Ok(())
    }

    fn check_address(&self, address: std::net::SocketAddr) -> Result<(), Error> {
        if self.address().is_some_and(|old| old != address) && self.switch_to != Some(address) {
            return Err(Error::OtherServer);
        }
        Ok(())
    }

    fn activate(&mut self, profile: vault::Profile) -> Result<(), Error> {
        let mut next = self.vault.state.clone();
        if self
            .address()
            .is_some_and(|address| address != profile.address)
        {
            next.seen.clear();
        }
        next.active = Some(profile);
        next.pending = None;
        self.vault
            .save(next)
            .map_err(|error| Error::SavedRemotely(Box::new(error)))
    }
}
