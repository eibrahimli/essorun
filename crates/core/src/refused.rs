//! What can go wrong. No text here ever repeats something that was locked.

use crate::{id::Id, keys::Signer, members::MembersName};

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
        "this command arrived too late, so it does not run. If it was sent just now, \
         the machine's clock may be ahead of the sending device's clock. Check automatic time on both"
    )]
    TooOld(Box<Sender>),
    #[error(
        "the command time on the sending device is ahead of the machine's clock, so the command does not run. \
         Check automatic time on both"
    )]
    FromTheFuture(Box<Sender>),
    #[error("a command must count for between 1 and 600 seconds")]
    CommandLifetime(Box<Sender>),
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
    /// See [`SeenCommands`](crate::command::SeenCommands).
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
    /// A list or a state of a session. The server came back from a backup, or it
    /// hides something.
    #[error("the server shows something older than what this device already knows")]
    Older,
    #[error("number {0} of this session now has another text than before")]
    Conflict(u64),
    /// The server does not show it, or this device never got the main key. When no
    /// other device opens it either, see [`crate::entry`].
    #[error("a key for this session is missing")]
    KeyMissing,
    /// The server is wrong or bad, or it came back from a backup and somebody
    /// else went on from there. See [`follow`](crate::devices::DeviceList::follow).
    #[error(
        "the list of devices on the server does not follow the one that was known here. Look at \
         the list on the server first. Then pair this device or machine again. A phone cannot pair \
         a computer: make a new start with the computer instead"
    )]
    OtherMembers,
    #[error("this change of the list of devices breaks a rule")]
    BadChange,
    /// Somebody with the 24 words asks once more.
    #[error("the list of devices has changed in the meantime. Try it again")]
    ListChanged,
    /// It is not in its own list. A daemon starts nothing from now on. To use it
    /// again, pair it again.
    #[error("this device or machine was removed by one of your devices")]
    Removed,
    /// Remove this device, or make a change with another one. Then it works
    /// again.
    #[error("one of your devices wrote something that nobody can open")]
    BadPartFrom(Box<Signer>),
    /// The server came back from a backup, or it hides something.
    #[error(
        "the server is missing part of the device list. After a backup restore, use the computer \
         with the latest list to make a new start"
    )]
    PartMissing,
    /// When the new one says this, the connected device has added it already.
    #[error(
        "this is another kind than the one that was chosen: a machine, a computer or a phone. If \
         it is already in your list, remove it there with a computer. Then start the pairing \
         again, and choose the right one"
    )]
    OtherKind,
    /// The code was used by two. The connected device has just added the other
    /// one, so the user must act there.
    #[error(
        "somebody else also used your code. With a computer, remove the device or machine that was \
         just added. When you have only a phone, make a new start with it. Then pair again with a \
         new code"
    )]
    OtherOffer,
}

#[test]
fn missing_server_parts_explain_how_to_reopen_the_server() {
    let message = Refused::PartMissing.to_string();
    assert!(message.contains("computer with the latest list"));
    assert!(message.contains("new start"));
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
            | Self::CommandLifetime(sender)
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
    #[error("a command must count for between 1 and 600 seconds")]
    CommandLifetime,
    #[error("this is too large")]
    TooLarge,
    #[error("a folder has a name that is not normal text")]
    NotText,
    #[error("this is signed by another device than the one it names")]
    OtherSigner,
    /// A session key from before a new main key or before a new pairing.
    #[error("this key does not count any more. Make a new one")]
    OtherKey,
    /// To let somebody in, they must be the present ones. New ones must be new.
    #[error("these are not the right 24 words for this")]
    OtherWords,
    /// They were set by a device that is removed, or that is not in the new list.
    #[error("another device knows these 24 words. Take new ones in the same step")]
    WordsNeeded,
    #[error("a device cannot remove itself. Do it with another one")]
    Itself,
    #[error("a machine cannot do this, only a device")]
    OtherKind,
    /// It would remove somebody, add a computer, or make a new main key or new
    /// words.
    #[error("a phone cannot do this. Do it with the Mac app or the command-line tool")]
    NeedsComputer,
    /// A phone needs the present main key and the letter for the words. Ask the
    /// server again. When it stays like this, a computer makes an
    /// [`Edit::Refresh`](crate::devices::Edit::Refresh).
    #[error(
        "this phone did not get everything that it needs for this. Try it again later. When that \
         does not help, open Essorun on your computer first"
    )]
    PartMissing,
    #[error("this device or machine is not in the list")]
    NotInList,
    /// An id and keys count only once, because somebody who left still has them.
    #[error(
        "this id or these keys are or were in the list already. Start the pairing again, so that \
         the new device or machine makes a new id and new keys"
    )]
    AlreadyKnown,
    /// Should never happen. Nothing was changed.
    #[error("this change breaks a rule")]
    BadChange,
}
