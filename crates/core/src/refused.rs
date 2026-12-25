//! What can go wrong. No text here ever repeats something that was locked.

use crate::{id::Id, keys::Signer};

/// Why something from outside does not count.
///
/// This is for the user and the log of the own machine. Never send it back to
/// the server, which would learn from it what to try next.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("this is cut off, too long, or not a message of Essorun")]
    NotReadable,
    #[error("this comes from a newer version of Essorun. Update this device")]
    UnknownVersion,
    /// The wrong key, or a single changed bit. Nobody can tell which.
    #[error("this cannot be opened with this key, or somebody changed it")]
    CannotOpen,
    #[error("this comes from a device that does not belong to you")]
    UnknownDevice,
    #[error("the signature is wrong")]
    BadSignature,
    #[error("this is meant for another machine")]
    OtherMachine,
    /// Often a wrong clock. The user must see this, so answer the sender.
    #[error(
        "this command is more than 10 minutes old, so it does not run. If you have just sent it, \
         a clock is wrong: turn on the automatic time on this machine and on your device, and \
         send it again"
    )]
    TooOld(Box<Sender>),
    #[error(
        "this command comes from the future, so it does not run. A clock is wrong: turn on the \
         automatic time on this machine and on your device, and send it again"
    )]
    FromTheFuture(Box<Sender>),
    /// Send the saved answer again, because the first one may have been lost.
    #[error("this command was already received")]
    Repeated(Box<Sender>),
    #[error("this command could not be saved, so it does not run")]
    NotSaved(Box<Sender>),
    #[error("this machine does not know this command. Update Essorun on it")]
    UnknownRequest(Box<Sender>),
    #[error("this answers another command")]
    OtherCommand,
    #[error("this belongs to another key")]
    OtherKey,
    /// The server gave something else than what was asked for.
    #[error("this belongs to another session, or to another place in it")]
    OtherPlace,
    #[error("this is older than what this device already knows")]
    Older,
    #[error("two devices changed the list of devices at the same time. Repeat the last change")]
    TwoLists,
    #[error("this list of devices breaks a rule, so the old one stays")]
    BadList,
    /// Nothing of it was saved.
    #[error("a part of this change is missing, so nothing was changed")]
    NotComplete,
    #[error("this is meant for a machine and not for a device, or the other way round")]
    OtherKind,
    #[error("this answers somebody else, who also used your code. Start again with a new code")]
    OtherOffer,
}

/// A device of the user sent this command, and the signature is good. So the
/// daemon can lock an [`Answer`](crate::command::Answer) for it that says what
/// is wrong. Never tell it to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub command: Id,
    pub device: Signer,
}

impl Refused {
    /// `None` when nobody knows who sent it. Then there is no answer.
    pub fn sender(&self) -> Option<&Sender> {
        match self {
            Self::TooOld(sender)
            | Self::FromTheFuture(sender)
            | Self::Repeated(sender)
            | Self::NotSaved(sender)
            | Self::UnknownRequest(sender) => Some(sender),
            _ => None,
        }
    }
}

/// Why something was not locked. This is a problem of the own machine.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CannotLock {
    #[error("this is too large")]
    TooLarge,
    #[error("a folder has a name that is not normal text")]
    NotText,
    #[error("this is signed by another device than the one it names")]
    OtherSigner,
    /// A session key or an older main key that was made for another main key.
    #[error("this key does not fit to the main key")]
    OtherKey,
    #[error("these are not the 24 words that belong to your devices")]
    OtherWords,
    #[error("the new 24 words are needed for this")]
    WordsNeeded,
    /// Get the newest list from the server. When nobody has it, see
    /// [`DeviceList::go_on`](crate::devices::DeviceList::go_on).
    #[error("somebody changed the list of devices. Get the newest one first")]
    OldList,
    #[error("this device already has the newest list")]
    NotNeeded,
    #[error("only a device can do this, and a machine never gets the main key")]
    OtherKind,
    #[error("this device or machine is not in the list")]
    NotInList,
    #[error("this device or machine is already in the list")]
    AlreadyKnown,
    #[error("the last device cannot be removed")]
    LastDevice,
}
