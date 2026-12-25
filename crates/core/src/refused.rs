//! What can go wrong. No text here ever repeats something that was locked.

use crate::{
    id::Id,
    keys::{KeyName, Signer},
    members::MembersName,
};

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
    #[error("this session went back to a former machine key")]
    OldMachineSigner,
    /// Often a wrong clock. The user must see this, so answer the sender.
    #[error(
        "this command is more than 10 minutes old, so it does not run. If you have just sent it, \
         a clock is wrong: turn on the automatic time on this machine and on your device, and \
         send a new command"
    )]
    TooOld(Box<Sender>),
    #[error(
        "this command comes from the future, so it does not run. A clock is wrong: turn on the \
         automatic time on this machine and on your device, and send a new command"
    )]
    FromTheFuture(Box<Sender>),
    /// Both sides ask the server for the newest list. The device can then send
    /// a new command. When it stays like this, see [`Agreement::Different`].
    ///
    /// [`Agreement::Different`]: crate::devices::Agreement::Different
    #[error(
        "this device and this machine do not have the same list of devices, so the command does \
         not run. Get the newest list first"
    )]
    OtherList(Box<Sender>, MembersName),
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
    #[error("this session has two different continuations, and nobody can tell which one is right")]
    TwoKeys(Option<KeyName>),
    #[error("entry {0} differs from the one already saved for this session")]
    EntryConflict(u64),
    #[error("a part of this session is missing")]
    KeyMissing,
    /// The server is wrong or bad, or somebody made two lists. The user pairs
    /// this device or machine again.
    #[error("the list of devices on the server does not follow the one on this device")]
    OtherMembers,
    #[error("check the newest device list with a trusted device before accepting commands")]
    SyncRequired,
    #[error("this change of the list of devices breaks a rule")]
    BadChange,
    #[error("this list breaks a rule")]
    BadList,
    #[error("the newest list of devices cannot be opened, or does not fit")]
    BadListFrom(Box<Signer>),
    #[error("this device was removed by another one")]
    Removed,
    #[error("this is meant for a machine and not for a device, or the other way round")]
    OtherKind,
    /// The code was used by two. The connected device has just added the other
    /// one, so the user must act there.
    #[error(
        "somebody else also used your code. Remove the device or machine that was just added, and \
         start again with a new code"
    )]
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
            | Self::OtherList(sender, _)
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
    /// A session key from before a new main key or before a new start.
    #[error("this key does not count any more. Make a new one")]
    OtherKey,
    #[error("these are not the 24 words that belong to your devices")]
    OtherWords,
    /// The 24 words were set by a device that leaves, so it knows them.
    #[error("the device that you remove knows your 24 words. Take new ones in the same step")]
    WordsNeeded,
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
    /// Ask the user before replacing the former machine.
    #[error("a machine that you removed had the same id. Does this one replace it?")]
    FormerMachine,
    #[error("the last device cannot be removed")]
    LastDevice,
    #[error("the device list is full of history. Save the history before starting again")]
    HistoryFull,
    /// Should never happen. Nothing was changed.
    #[error("this change breaks a rule")]
    BadChange,
}
