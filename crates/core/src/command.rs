//! A request of a device to a daemon, and the answer.
//!
//! The server passes both on. It cannot read them, and what it makes up,
//! changes, repeats, sends to another machine or sends later is refused. A
//! command counts for 10 minutes. Only a change of the list of devices also
//! reaches a machine that was off for longer (see [`crate::members`]).
//!
//! [`LockedCommand`]:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 16 | the machine, so that the server knows where to send it |
//! | the rest | a letter for the daemon |
//!
//! A letter is signed, and then locked for one receiver:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 32 | public key that is used only once |
//! | 16 | proof that nothing was changed |
//! | 18, locked | the label `essorun/command/1`, with its length in front |
//! | 32, locked | who signed it |
//! | 64, locked | the signature, over the label, the receiver and the content |
//! | the rest, locked | the content |
//!
//! The content is the id of the command (16), the machine (16), the moment
//! (8, milliseconds since 1970), the name of the newest link that the device
//! has (32), and the request as JSON.
//!
//! [`LockedAnswer`] is a letter for the device that asked, with the label
//! `essorun/answer/1`. Its content is the id of the command (16) and the reply
//! as JSON.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
};

use serde::Serialize;
use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused, Sender,
    api::{Moment, Reply, Request},
    bytes::{ID, Reader, VERSION, Writer},
    devices::DeviceList,
    id::Id,
    keys::{DeviceKeys, LockKey, Signer, SigningKey},
    letter,
    members::{MembersName, Role},
    sign::Label,
};

const COMMAND: Label = Label::new("essorun/command/1");
const ANSWER: Label = Label::new("essorun/answer/1");

const MINUTE: i64 = 60 * 1000;
/// Nothing runs later by surprise. A command for a machine that is off is not
/// kept, and the device says "Not sent".
const OLDEST: i64 = 10 * MINUTE;
/// Two clocks are never exactly the same.
const MOST_AHEAD: i64 = 10 * MINUTE;
/// How long after `sent` a daemon remembers a command: 25 hours.
///
/// The command could count until 10 minutes after `sent`. When the daemon
/// forgets it by its own clock, and this clock is then set back by up to a day,
/// it shows a time that is still 1 hour after `sent`. So the command is too old,
/// and 50 minutes are left for clocks that are a little wrong.
const REMEMBERED: i64 = 25 * 60 * MINUTE;

/// What a device asks of a machine.
#[derive(Clone, PartialEq, Eq)]
pub struct Command {
    /// Made by the device. Each id counts once, also when the machine refuses the
    /// command. (When the machine could not save it, see [`SeenCommands`].) To try
    /// again, make a new command. The request inside has an id of its own, so
    /// nothing is done twice.
    pub id: Id,
    pub from: Signer,
    /// The machine.
    pub to: Id,
    pub sent: Moment,
    pub request: Request,
}

/// Leaves out the request, because `Debug` often ends up in a log.
impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Command")
            .field("id", &self.id)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("sent", &self.sent)
            .finish_non_exhaustive()
    }
}

impl Command {
    /// With the newest list of this device.
    pub fn lock(
        &self,
        signing: &SigningKey,
        list: &DeviceList,
    ) -> Result<LockedCommand, CannotLock> {
        let head = list.members();
        let (Some(_), Some(daemon)) = (head.device(self.from), head.machine(&self.to)) else {
            return Err(CannotLock::NotInList);
        };
        if signing.signer() != self.from {
            return Err(CannotLock::OtherSigner);
        }
        let request = to_json(&self.request)?;
        let content = Writer::with_space(2 * ID + 40 + request.len())
            .id(&self.id)
            .id(&self.to)
            .add(&self.sent.0.to_be_bytes())
            .add(&head.name().to_bytes())
            .add(&request)
            .finish();
        Ok(LockedCommand {
            machine: self.to.clone(),
            letter: letter::lock(COMMAND, signing, &daemon.device.receiver, &content)?,
        })
    }
}

/// A command on its way. The server sees the machine and the size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedCommand {
    machine: Id,
    letter: Vec<u8>,
}

impl LockedCommand {
    pub fn machine(&self) -> &Id {
        &self.machine
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        Writer::with_space(1 + ID + self.letter.len())
            .add(&[VERSION])
            .id(&self.machine)
            .add(&self.letter)
            .finish_public()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        Ok(Self {
            machine: reader.id()?,
            letter: reader.rest().to_vec(),
        })
    }

    /// For the daemon, with its newest list. After a start, it follows the server
    /// before it opens the first command. A machine that is not in its own list
    /// takes no command from anybody.
    ///
    /// A machine that was set back to an old backup is like one that did not hear
    /// of a removal yet: a bad server can hide it, also when the machine
    /// confirmed it before.
    pub fn open(
        &self,
        keys: &DeviceKeys,
        machine: &Id,
        list: &DeviceList,
        now: Moment,
        seen: &mut impl SeenCommands,
    ) -> Result<Command, Refused> {
        if self.machine != *machine {
            return Err(Refused::OtherMachine);
        }
        if list.present_signer(machine) != Some(keys.signing.signer()) {
            return Err(Refused::Removed);
        }
        let devices = list.members().devices().iter();
        let known = devices.map(|m| m.device.signer).collect::<Vec<_>>();
        let (from, content) = letter::open(COMMAND, &keys.lock, &known, &self.letter)?;
        let mut reader = Reader::new(&content);
        let id = reader.id()?;
        let to = reader.array::<ID>()?;
        let sent = Moment(i64::from_be_bytes(reader.array()?));
        let sender = || {
            Box::new(Sender {
                command: id.clone(),
                device: from,
            })
        };
        let age = now.0.saturating_sub(sent.0);
        // A wrong time may be right some day, so this one is never forgotten. Its
        // time also must not count as the last one of everything that was
        // forgotten: with a time far ahead, nothing else would run until then.
        let until = match (-MOST_AHEAD..=OLDEST).contains(&age) {
            true => sent.0.saturating_add(REMEMBERED),
            false => i64::MAX,
        };
        // It comes first, so that a refused command never runs later.
        match seen.remember(&id, Moment(until)) {
            Ok(true) => {}
            Ok(false) => return Err(Refused::Repeated(sender())),
            Err(NotSaved) => return Err(Refused::NotSaved(sender())),
        }
        if to.as_slice() != machine.as_str().as_bytes() {
            return Err(Refused::OtherMachine);
        }
        if age > OLDEST {
            return Err(Refused::TooOld(sender()));
        }
        if age < -MOST_AHEAD {
            return Err(Refused::FromTheFuture(sender()));
        }
        if !list.knows(MembersName::read(&mut reader)?) {
            return Err(Refused::OtherList(sender(), list.members().name()));
        }
        let request =
            serde_json::from_slice(reader.rest()).map_err(|_| Refused::UnknownRequest(sender()))?;
        Ok(Command {
            id,
            from,
            to: machine.clone(),
            sent,
            request,
        })
    }
}

/// The commands that a daemon already received. The server could send an old
/// one again, and a lost connection does the same by accident.
///
/// A daemon may forget a command when its clock is after `until`. This is safe
/// when the clock is set back later by up to a day. To be safe with any clock,
/// it also saves the latest `until` that it ever forgot, and answers `false` for
/// everything that is not later than that. [`SeenInMemory`] shows how.
///
/// **When the disk is full**, nothing can be saved, also not that a command was
/// refused. So a daemon keeps the ids of these commands in memory, and answers
/// `false` for them until it ends. Only when it ends within 10 minutes, the server
/// can send such a command again, and then it runs.
pub trait SeenCommands {
    /// Saves the id, also when the command is refused after that. `false` when it
    /// is there already. It must be on the disk before this returns.
    fn remember(&mut self, command: &Id, until: Moment) -> Result<bool, NotSaved>;
}

/// For example because the disk is full. The command does not run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the command could not be saved")]
pub struct NotSaved;

/// Forgets everything when the program ends. For tests and examples only: a
/// daemon needs a saved list, or it runs a command again after a restart.
#[derive(Debug, Default)]
pub struct SeenInMemory {
    until: BTreeMap<Id, Moment>,
    /// The latest `until` of everything that was forgotten.
    forgotten: Option<Moment>,
}

impl SeenInMemory {
    pub fn forget_old(&mut self, now: Moment) {
        let forgotten = &mut self.forgotten;
        self.until.retain(|_, until| {
            let keep = *until >= now;
            if !keep {
                *forgotten = (*forgotten).max(Some(*until));
            }
            keep
        });
    }
}

impl SeenCommands for SeenInMemory {
    fn remember(&mut self, command: &Id, until: Moment) -> Result<bool, NotSaved> {
        if self.forgotten.is_some_and(|forgotten| until <= forgotten) {
            return Ok(false);
        }
        let Entry::Vacant(slot) = self.until.entry(command.clone()) else {
            return Ok(false);
        };
        slot.insert(until);
        Ok(true)
    }
}

/// What the daemon answers.
///
/// One command can have several answers, such as for [`Request::Follow`]. The
/// server can repeat or reorder them, so a device goes by the numbers of the
/// entries inside.
#[derive(Clone, PartialEq, Eq)]
pub struct Answer {
    pub command: Id,
    pub reply: Reply,
}

/// Leaves out the reply, because `Debug` often ends up in a log.
impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answer")
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}

impl Answer {
    /// For the daemon, with its newest list. `device` asked for it. Somebody who
    /// was removed gets no answer any more, also not to an old question.
    pub fn lock(
        &self,
        signing: &SigningKey,
        list: &DeviceList,
        device: Signer,
    ) -> Result<LockedAnswer, CannotLock> {
        let head = list.members();
        if !matches!(head.role(signing.signer()), Some(Role::Machine(_))) {
            return Err(CannotLock::OtherSigner);
        }
        let device = head.device(device).ok_or(CannotLock::NotInList)?;
        let reply = to_json(&self.reply)?;
        let content = Writer::with_space(ID + reply.len())
            .id(&self.command)
            .add(&reply)
            .finish();
        letter::lock(ANSWER, signing, &device.device.receiver, &content).map(LockedAnswer)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedAnswer(Vec<u8>);

impl LockedAnswer {
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.clone()
    }

    /// Everything is checked in [`open`](Self::open).
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }

    /// Only from the present machine with this id.
    pub fn open(
        &self,
        key: &LockKey,
        list: &DeviceList,
        machine: &Id,
        command: &Id,
    ) -> Result<Answer, Refused> {
        let daemon = list.present_signer(machine).ok_or(Refused::UnknownDevice)?;
        let (_, content) = letter::open(ANSWER, key, &[daemon], &self.0)?;
        let mut reader = Reader::new(&content);
        let id = reader.id()?;
        if id != *command {
            return Err(Refused::OtherCommand);
        }
        // Without the reason of serde, which can repeat a part of the text.
        let reply = serde_json::from_slice(reader.rest()).map_err(|_| Refused::NotReadable)?;
        Ok(Answer { command: id, reply })
    }
}

fn to_json(content: &impl Serialize) -> Result<Zeroizing<Vec<u8>>, CannotLock> {
    serde_json::to_vec(content)
        .map(Zeroizing::new)
        .map_err(|_| CannotLock::NotText)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        devices::{Edit, Kind},
        testing::{Mac, with_a_changed_bit},
    };

    /// A phone, a machine and a clock.
    struct Try {
        phone: Mac,
        daemon: DeviceKeys,
        machine: Id,
        now: Moment,
        seen: SeenInMemory,
    }

    impl Try {
        fn new() -> Self {
            let mut phone = Mac::new();
            let (daemon, vps) = phone.add(Kind::Machine, "vps");
            Self {
                phone,
                daemon,
                machine: vps.id,
                now: Moment(1_800_000_000_000),
                seen: SeenInMemory::default(),
            }
        }

        fn command(&self) -> Command {
            Command {
                id: Id::random(),
                from: self.phone.keys.signing.signer(),
                to: self.machine.clone(),
                sent: self.now,
                request: Request::Say {
                    id: Id::random(),
                    session: Id::random(),
                    text: "Fix the login bug".to_owned(),
                },
            }
        }

        fn sender(&self, command: &Command) -> Box<Sender> {
            Box::new(Sender {
                command: command.id.clone(),
                device: command.from,
            })
        }

        fn lock(&self, command: &Command) -> LockedCommand {
            command
                .lock(&self.phone.keys.signing, &self.phone.list)
                .unwrap()
        }

        /// A letter with any content, from anybody.
        fn forge(&self, by: &SigningKey, content: &[u8]) -> LockedCommand {
            let daemon = self.daemon.lock.receiver();
            LockedCommand {
                machine: self.machine.clone(),
                letter: letter::lock(COMMAND, by, &daemon, content).unwrap(),
            }
        }

        fn content(&self, command: &Command) -> Writer {
            Writer::with_space(0)
                .id(&command.id)
                .id(&command.to)
                .add(&command.sent.0.to_be_bytes())
                .add(&self.phone.list.members().name().to_bytes())
        }

        fn open(&mut self, locked: &LockedCommand) -> Result<Command, Refused> {
            let (keys, list) = (&self.daemon, &self.phone.list);
            locked.open(keys, &self.machine, list, self.now, &mut self.seen)
        }
    }

    #[test]
    fn a_good_command_arrives() {
        let mut t = Try::new();
        let command = t.command();
        let locked = LockedCommand::from_bytes(&t.lock(&command).to_bytes()).unwrap();
        assert_eq!(locked.machine(), &t.machine);
        assert_eq!(t.open(&locked), Ok(command));
    }

    #[test]
    fn a_command_from_the_server_is_refused() {
        let mut t = Try::new();
        // The server knows every public key, but no secret one.
        let server = SigningKey::random();
        let command = t.command();
        let json = to_json(&command.request).unwrap();
        let content = t.content(&command).add(&json).finish();
        let good = t.forge(&t.phone.keys.signing, &content);
        let locked = t.forge(&server, &content);
        assert_eq!(t.open(&locked), Err(Refused::UnknownDevice));

        // It names the phone as the signer, and signs with its own key.
        let signature = server.sign(COMMAND, &content);
        let letter = Writer::with_space(0)
            .add(&command.from.to_bytes())
            .add(&signature.to_bytes())
            .add(&content)
            .finish();
        let receiver = t.daemon.lock.receiver();
        let locked = LockedCommand {
            machine: t.machine.clone(),
            letter: receiver.lock(COMMAND, &letter).unwrap(),
        };
        assert_eq!(t.open(&locked), Err(Refused::BadSignature));
        // The same content from the phone runs.
        assert_eq!(t.open(&good), Ok(command));
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let mut t = Try::new();
        let good = t.lock(&t.command()).to_bytes();
        for bad in with_a_changed_bit(&good) {
            let refused = LockedCommand::from_bytes(&bad).and_then(|bad| t.open(&bad));
            assert!(refused.is_err());
        }
        let good = LockedCommand::from_bytes(&good).unwrap();
        assert!(t.open(&good).is_ok());
    }

    #[test]
    fn a_command_for_another_machine_is_refused() {
        let mut t = Try::new();
        let (_, pi) = t.phone.add(Kind::Machine, "pi");
        let mut command = t.command();
        command.to = pi.id.clone();
        let mut locked = t.lock(&command);
        assert_eq!(t.open(&locked), Err(Refused::OtherMachine));
        // The server writes the right machine on the outside.
        locked.machine = t.machine.clone();
        assert_eq!(t.open(&locked), Err(Refused::CannotOpen));
        // The device locks it for the wrong machine.
        let json = to_json(&command.request).unwrap();
        let content = t.content(&command).add(&json).finish();
        let locked = t.forge(&t.phone.keys.signing, &content);
        assert_eq!(t.open(&locked), Err(Refused::OtherMachine));
        // And a good command with the wrong machine on the outside.
        let mut locked = t.lock(&t.command());
        locked.machine = pi.id.clone();
        assert_eq!(t.open(&locked), Err(Refused::OtherMachine));
        // Nobody can send something to a machine that is not in the list.
        command.to = Id::random();
        let refused = command.lock(&t.phone.keys.signing, &t.phone.list);
        assert_eq!(refused, Err(CannotLock::NotInList));
    }

    #[test]
    fn unknown_and_removed_devices_are_refused() {
        let mut t = Try::new();
        let (tablet, known) = t.phone.add(Kind::Device, "tablet");
        let command = Command {
            from: tablet.signing.signer(),
            ..t.command()
        };
        let list = t.phone.list.clone();
        let locked = command.lock(&tablet.signing, &list).unwrap();
        t.phone.change(Edit::Remove {
            signers: &[known.device.signer],
            words: None,
        });
        assert_eq!(t.open(&locked), Err(Refused::UnknownDevice));
        // It ran before.
        t.phone.list = list;
        assert_eq!(t.open(&locked), Ok(command));
    }

    #[test]
    fn a_command_counts_for_10_minutes() {
        let mut t = Try::new();
        let start = t.now.0;
        let command = t.command();
        let (locked, sender) = (t.lock(&command), t.sender(&command));
        t.now = Moment(start + 10 * MINUTE + 1);
        let refused = t.open(&locked).unwrap_err();
        assert_eq!(refused, Refused::TooOld(sender.clone()));
        // The daemon can answer the phone, and the text helps.
        assert_eq!(refused.sender(), Some(&*sender));
        assert!(refused.to_string().contains("automatic time"));
        t.now = Moment(start - 10 * MINUTE - 1);
        t.seen = SeenInMemory::default();
        let refused = t.open(&locked).unwrap_err();
        assert_eq!(refused, Refused::FromTheFuture(sender));
        assert!(refused.to_string().contains("automatic time"));
        for now in [start + 10 * MINUTE, start - 10 * MINUTE] {
            t.now = Moment(now);
            t.seen = SeenInMemory::default();
            assert!(t.open(&locked).is_ok());
        }
    }

    #[test]
    fn a_refused_command_stays_refused_after_the_clock_catches_up() {
        let mut t = Try::new();
        let mut command = t.command();
        command.sent = Moment(t.now.0 + 10 * MINUTE + 1);
        let locked = t.lock(&command);
        let sender = t.sender(&command);
        assert_eq!(t.open(&locked), Err(Refused::FromTheFuture(sender.clone())));

        t.now = command.sent;
        assert_eq!(t.open(&locked), Err(Refused::Repeated(sender)));

        command.id = Id::random();
        let locked = t.lock(&command);
        assert_eq!(t.open(&locked), Ok(command));
    }

    #[test]
    fn a_moment_that_makes_no_sense_is_refused() {
        let mut t = Try::new();
        for sent in [i64::MIN, i64::MAX] {
            let mut command = t.command();
            command.sent = Moment(sent);
            let (locked, sender) = (t.lock(&command), t.sender(&command));
            let why = match sent {
                i64::MIN => Refused::TooOld(sender),
                _ => Refused::FromTheFuture(sender),
            };
            assert_eq!(t.open(&locked), Err(why));
        }
    }

    /// Forgets by its clock only, without the safety net of [`SeenInMemory`].
    #[derive(Default)]
    struct ByClock(BTreeMap<Id, Moment>);

    impl SeenCommands for ByClock {
        fn remember(&mut self, command: &Id, until: Moment) -> Result<bool, NotSaved> {
            Ok(self.0.insert(command.clone(), until).is_none())
        }
    }

    /// Every 10 minutes for two days, the clock is set back by 0 to 24 hours,
    /// and the server sends the command again.
    #[test]
    fn a_repeated_command_is_refused_also_when_the_clock_is_set_back_by_a_day() {
        let t = Try::new();
        for ahead in [-10, 0, 10] {
            let mut command = t.command();
            command.sent = Moment(t.now.0 + ahead * MINUTE);
            let locked = t.lock(&command);
            let mut seen = ByClock::default();
            let open = |now: i64, seen: &mut ByClock| {
                let list = &t.phone.list;
                locked.open(&t.daemon, &t.machine, list, Moment(now), seen)
            };
            assert!(open(t.now.0, &mut seen).is_ok());
            for passed in 0..2 * 24 * 6 {
                let now = t.now.0 + passed * 10 * MINUTE;
                seen.0.retain(|_, until| until.0 >= now);
                for back in [0, 1, 12, 23, 24] {
                    let refused = open(now - back * 60 * MINUTE, &mut seen);
                    assert!(refused.is_err(), "{ahead} {passed} {back}");
                }
            }
            // The clock was 3 days ahead for a moment. Here time alone fails.
            seen.0.clear();
            assert!(open(t.now.0, &mut seen).is_ok());
        }
    }

    #[test]
    fn a_repeated_command_is_refused_with_any_clock() {
        let mut t = Try::new();
        let command = t.command();
        let locked = t.lock(&command);
        assert!(t.open(&locked).is_ok());
        // The clock jumps ahead by a month, and back again.
        t.seen.forget_old(Moment(t.now.0 + 30 * 24 * 60 * MINUTE));
        assert!(t.seen.until.is_empty());
        let repeated = Refused::Repeated(t.sender(&command));
        assert_eq!(t.open(&locked), Err(repeated));
        // A command that was made later still counts.
        t.now.0 += 1;
        let next = t.lock(&t.command());
        assert!(t.open(&next).is_ok());
    }

    #[test]
    fn a_command_that_cannot_be_saved_does_not_run() {
        struct FullDisk;
        impl SeenCommands for FullDisk {
            fn remember(&mut self, _: &Id, _: Moment) -> Result<bool, NotSaved> {
                Err(NotSaved)
            }
        }
        let t = Try::new();
        let command = t.command();
        let locked = t.lock(&command);
        let list = &t.phone.list;
        let refused = locked.open(&t.daemon, &t.machine, list, t.now, &mut FullDisk);
        assert_eq!(refused, Err(Refused::NotSaved(t.sender(&command))));
    }

    #[test]
    fn a_request_from_a_newer_version_is_named_by_its_id() {
        let mut t = Try::new();
        let command = t.command();
        let content = t.content(&command);
        let content = content.add(br#"{"fly":{"to":"the moon"}}"#).finish();
        let locked = t.forge(&t.phone.keys.signing, &content);
        let refused = Refused::UnknownRequest(t.sender(&command));
        assert_eq!(t.open(&locked), Err(refused));
        assert!(matches!(t.open(&locked), Err(Refused::Repeated(_))));
    }

    #[test]
    fn a_command_is_signed_by_the_device_that_it_names() {
        let t = Try::new();
        let refused = t.command().lock(&SigningKey::random(), &t.phone.list);
        assert_eq!(refused, Err(CannotLock::OtherSigner));
    }

    #[test]
    fn an_answer_counts_only_for_its_command_daemon_and_device() {
        let mut t = Try::new();
        let (pi, known) = t.phone.add(Kind::Machine, "pi");
        let answer = Answer {
            command: Id::random(),
            reply: Reply::Done,
        };
        let (list, phone) = (&t.phone.list, &t.phone.keys);
        let to = phone.signing.signer();
        let locked = answer.lock(&t.daemon.signing, list, to).unwrap();
        let locked = LockedAnswer::from_bytes(&locked.to_bytes());
        let open = |key: &LockKey, machine: &Id, command: &Id| {
            LockedAnswer::from_bytes(&locked.to_bytes()).open(key, list, machine, command)
        };
        let id = &answer.command;
        assert_eq!(open(&phone.lock, &t.machine, id), Ok(answer.clone()));
        let refused = open(&phone.lock, &t.machine, &Id::random());
        assert_eq!(refused, Err(Refused::OtherCommand));
        for machine in [&known.id, &Id::random()] {
            let refused = open(&phone.lock, machine, id);
            assert_eq!(refused, Err(Refused::UnknownDevice));
        }
        let refused = open(&LockKey::random(), &t.machine, id);
        assert_eq!(refused, Err(Refused::CannotOpen));
        for bad in with_a_changed_bit(&locked.to_bytes()) {
            let bad = LockedAnswer::from_bytes(&bad);
            assert!(bad.open(&phone.lock, list, &t.machine, id).is_err());
        }

        // Only a present machine answers, and only a present device gets it.
        let refused = answer.lock(&phone.signing, list, to);
        assert_eq!(refused, Err(CannotLock::OtherSigner));
        let refused = answer.lock(&pi.signing, list, known.device.signer);
        assert_eq!(refused, Err(CannotLock::NotInList));
    }

    #[test]
    fn a_log_never_shows_the_text() {
        let t = Try::new();
        let command = t.command();
        assert!(!format!("{command:?}").contains("login"));
        let answer = Answer {
            command: command.id,
            reply: Reply::Problem(crate::api::Problem::other("login")),
        };
        assert!(!format!("{answer:?}").contains("login"));
    }
}
