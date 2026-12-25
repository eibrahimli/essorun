//! What the server knows about the list of devices, and how it is changed.
//!
//! [`Members`] says who may connect. The server can read it, and only a device
//! can sign it, so nobody else can tell the server to let somebody in. The
//! server keeps the signed bytes and shows them to every device, and each device
//! checks them itself ([`DeviceList::check_members`]). So the server cannot make
//! up that somebody was removed or came in.
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 32 | signer |
//! | 64 | signature, over the label `essorun/members/1` and the rest |
//! | 8 | number |
//! | 8 | number of the list of devices that belongs to it |
//! | 16 | name of the main key |
//! | 32 | signer of the 24 words |
//! | 2, and for each one 48 | the devices: id (16) and signer (32) |
//! | 2, and for each one 48 | the machines, in the same way |
//! | 1, or 49 | 0, or 1 and the device that came in with the 24 words |
//!
//! # Who may do what
//!
//! | [`Role`] | May do |
//! | --- | --- |
//! | `Device` | read everything, send commands, answer a pairing, change the members |
//! | `Machine` | send its own entries and envelopes, get commands and its lists |
//! | `Words` | get the backup, the copy of the list and the older main keys, and add one device with [`Members::with_words`] |
//! | `Recovered` | read what a device may read. No commands, no pairing, no change of the members |
//!
//! `Words` is somebody who has only the 24 words, and `Recovered` the one device
//! that they added. The words may be in the wrong hands, so they never give
//! control. The next change of a device ends it: either the user adds this device
//! in the normal way, or it is gone. **All other devices must show it** ("a new
//! device came in with your 24 words. Was that you?"). When no device is left,
//! the user starts the server again on the server itself ([`Members::start`]).
//!
//! # A change
//!
//! [`Change`] is one message with everything that belongs together. The server
//! saves all of it in one step, or nothing. So there is no list that only some
//! can get.
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 4 + any | the signed members |
//! | 4 + any | copy of the list, see [`crate::recovery`] |
//! | 4 + 0 or 114 | the older main key. It is there when the main key is new |
//! | 4 + 0 or 98 | backup. It is there when the user typed the words |
//! | 2, and for each one 16 + 4 + any | the list for everybody: id, and a letter. The devices first, then the machines, in the order of the members |
//!
//! # What the server must do
//!
//! - Take a change only from the connection of the device that signed it, and
//!   check it with [`Change::open_next`]. Then save everything in one step.
//! - Cut off everybody who is no longer in the members, at once.
//! - Compare the id **and** the signer of each connection. Otherwise a machine
//!   could take the place of another one.
//! - Keep all signed members and all lists, in their order. A machine that was
//!   off opens them one after the other, because list 5 may be signed by a device
//!   that came with list 4.
//! - Keep all older main keys. Replace the copy with each change, and the backup
//!   only when there is a new one. After new words, delete the old backup.
//! - Give each list only to the one it is for, and keep the newest confirmation
//!   of everybody for the devices.
//!
//! **After the server comes back from a backup**, its members are old, and a
//! removed device is in them. It must not let anybody in before a device has
//! started it again with the newest members. The user allows this on the server
//! itself ([`Change::open_start`]).

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    devices::{DeviceList, MOST_KNOWN, read_list, read_number, read_signer, write_list},
    id::Id,
    keys::{KeyName, Signer, SigningKey},
    recovery::{RecoveryKey, backup_name, copy_name, older_names},
    sign::{Label, Signature},
};

const MEMBERS: Label = Label::new("essorun/members/1");

const MEMBER: usize = ID + 32;
const MOST_MEMBERS: usize = 300 + 2 * MOST_KNOWN * MEMBER;
/// The largest possible change is a bit smaller. 32 MiB.
const MOST_CHANGE: usize = 32 * 1024 * 1024;
/// The most that a number may go up at once.
const MOST_STEPS: u64 = 1000;

/// Somebody that the server lets in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: Id,
    pub signer: Signer,
}

/// What somebody who connects may do. The table is above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role<'a> {
    Device(&'a Id),
    Machine(&'a Id),
    Recovered(&'a Id),
    Words,
}

/// Who may connect to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    number: u64,
    list: u64,
    main: KeyName,
    recovery: Signer,
    devices: Vec<Member>,
    machines: Vec<Member>,
    recovered: Option<Member>,
}

impl Members {
    pub(crate) fn of_list(
        number: u64,
        main: KeyName,
        recovery: Signer,
        devices: Vec<Member>,
        machines: Vec<Member>,
    ) -> Self {
        Self {
            number,
            list: number,
            main,
            recovery,
            devices,
            machines,
            recovered: None,
        }
    }

    /// Goes up with each change.
    pub fn number(&self) -> u64 {
        self.number
    }

    /// The number of the list of devices that belongs to it. It is lower than
    /// [`number`](Self::number) when somebody came in with the words since then.
    pub fn list(&self) -> u64 {
        self.list
    }

    /// The main key that is used now.
    pub fn main(&self) -> KeyName {
        self.main
    }

    pub fn recovery(&self) -> Signer {
        self.recovery
    }

    pub fn devices(&self) -> &[Member] {
        &self.devices
    }

    pub fn machines(&self) -> &[Member] {
        &self.machines
    }

    /// The device that came in with the 24 words. Show it to the user on every
    /// device, and ask whether that was them.
    pub fn recovered(&self) -> Option<&Member> {
        self.recovered.as_ref()
    }

    /// Who is this? Nobody else may connect. Also compare the id.
    pub fn role(&self, signer: &Signer) -> Option<Role<'_>> {
        let find = |list: &'_ [Member]| list.iter().position(|member| member.signer == *signer);
        if let Some(at) = find(&self.devices) {
            return Some(Role::Device(&self.devices[at].id));
        }
        if let Some(at) = find(&self.machines) {
            return Some(Role::Machine(&self.machines[at].id));
        }
        match &self.recovered {
            Some(member) if member.signer == *signer => Some(Role::Recovered(&member.id)),
            _ => (self.recovery == *signer).then_some(Role::Words),
        }
    }

    pub(crate) fn is_device(&self, signer: &Signer) -> bool {
        matches!(self.role(signer), Some(Role::Device(_)))
    }

    /// For a new device that has only the 24 words: the signed members that let
    /// it in. It replaces a device that came in the same way before.
    pub fn with_words(&self, words: &RecoveryKey, new: Member) -> Result<Vec<u8>, CannotLock> {
        if words.signer() != self.recovery {
            return Err(CannotLock::OtherWords);
        }
        let next = Self {
            number: self.number + 1,
            recovered: Some(new),
            ..self.clone()
        };
        if !next.makes_sense() {
            return Err(CannotLock::AlreadyKnown);
        }
        Ok(next.sign_with(&words.signing()))
    }

    /// For the server. `self` is what counts now.
    pub fn open_next(&self, signed: &[u8]) -> Result<Self, Refused> {
        let (next, by) = self.open_by_known(signed)?;
        check_number(self.number, next.number, || *self == next)?;
        self.allows(&next, &by)
            .then_some(next)
            .ok_or(Refused::BadList)
    }

    /// For a device, which may already have these.
    pub(crate) fn open_same_or_next(&self, signed: &[u8]) -> Result<Self, Refused> {
        let (next, _) = self.open_by_known(signed)?;
        if next == *self {
            return Ok(next);
        }
        self.open_next(signed)
    }

    /// For a new server, and for one that comes back from an old backup. The
    /// user allows this on the server itself, for example with a one-time code.
    /// The number can be any, and the signer must be one of the devices.
    pub fn start(signed: &[u8]) -> Result<Self, Refused> {
        let (members, signer) = Self::open(signed)?;
        members
            .is_device(&signer)
            .then_some(members)
            .ok_or(Refused::UnknownDevice)
    }

    /// Reads what this server accepted before, from its own database. It asks
    /// nobody whether the signer may do this, so never use it for anything else.
    pub fn read_accepted(signed: &[u8]) -> Result<Self, Refused> {
        Self::open(signed).map(|(members, _)| members)
    }

    /// Do these belong to the list with the members `own`? Somebody may have
    /// come in with the words since then.
    pub(crate) fn belong_to(&self, own: &Self) -> bool {
        let without_recovered = Self {
            number: own.number,
            recovered: None,
            ..self.clone()
        };
        self.number >= own.number && without_recovered == *own
    }

    pub(crate) fn sign(&self, signing: &SigningKey) -> Result<Vec<u8>, CannotLock> {
        self.is_device(&signing.signer())
            .then(|| self.sign_with(signing))
            .ok_or(CannotLock::OtherSigner)
    }

    fn sign_with(&self, signing: &SigningKey) -> Vec<u8> {
        let content = self.write();
        Writer::with_space(97 + content.len())
            .add(&[VERSION])
            .add(&signing.signer().to_bytes())
            .add(&signing.sign(MEMBERS, &content).to_bytes())
            .add(&content)
            .finish_public()
    }

    /// The rules for a next one, apart from its number.
    fn allows(&self, next: &Self, by: &Signer) -> bool {
        if *by == self.recovery {
            // The words let one device in, and change nothing else.
            let without = Self {
                number: self.number,
                recovered: self.recovered.clone(),
                ..next.clone()
            };
            return next.recovered.is_some() && without == *self;
        }
        let removed = |old: &Member| !next.devices.contains(old);
        let needs_new_main = self.devices.iter().any(removed) || next.recovery != self.recovery;
        next.is_device(by)
            && next.recovered.is_none()
            && next.list == next.number
            && main_fits(
                &self.main,
                &next.main,
                next.number - self.number,
                needs_new_main,
            )
    }

    fn open_by_known(&self, signed: &[u8]) -> Result<(Self, Signer), Refused> {
        check_size(signed, MOST_MEMBERS)?;
        let mut reader = Reader::new(signed);
        reader.version()?;
        let signer: [u8; 32] = reader.array()?;
        let mut known = self.devices.iter().map(|member| &member.signer);
        known
            .any(|known| known.to_bytes() == signer)
            .then_some(())
            .or_else(|| (self.recovery.to_bytes() == signer).then_some(()))
            .ok_or(Refused::UnknownDevice)?;
        Self::open(signed)
    }

    /// Checks the signature, but not who signed.
    fn open(signed: &[u8]) -> Result<(Self, Signer), Refused> {
        check_size(signed, MOST_MEMBERS)?;
        let mut reader = Reader::new(signed);
        reader.version()?;
        let signer = read_signer(&mut reader)?;
        let signature = Signature::from_bytes(reader.array()?);
        let content = reader.rest();
        signer.check(MEMBERS, content, &signature)?;
        let mut reader = Reader::new(content);
        let members = Self::read(&mut reader)?;
        reader.end()?;
        Ok((members, signer))
    }

    fn write(&self) -> Vec<u8> {
        let write =
            |writer: Writer, member: &Member| writer.id(&member.id).add(&member.signer.to_bytes());
        let writer = Writer::with_space(MOST_MEMBERS)
            .add(&self.number.to_be_bytes())
            .add(&self.list.to_be_bytes())
            .add(&self.main.to_bytes())
            .add(&self.recovery.to_bytes());
        let writer = write_list(writer, &self.devices, write);
        let writer = write_list(writer, &self.machines, write);
        match &self.recovered {
            None => writer.add(&[0]),
            Some(member) => write(writer.add(&[1]), member),
        }
        .finish_public()
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        let read = |reader: &mut Reader<'_>| {
            Ok(Member {
                id: reader.id()?,
                signer: read_signer(reader)?,
            })
        };
        let members = Self {
            number: read_number(reader)?,
            list: read_number(reader)?,
            main: KeyName::read(reader)?,
            recovery: read_signer(reader)?,
            devices: read_list(reader, read)?,
            machines: read_list(reader, read)?,
            recovered: match reader.array()? {
                [0] => None,
                [1] => Some(read(reader)?),
                _ => return Err(Refused::NotReadable),
            },
        };
        members
            .makes_sense()
            .then_some(members)
            .ok_or(Refused::BadList)
    }

    /// At least one device, and nobody twice.
    fn makes_sense(&self) -> bool {
        let everybody = || {
            let known = self.devices.iter().chain(&self.machines);
            known.chain(&self.recovered)
        };
        let twice = everybody().enumerate().any(|(at, member)| {
            member.signer == self.recovery
                || everybody()
                    .take(at)
                    .any(|other| other.id == member.id || other.signer == member.signer)
        });
        !self.devices.is_empty() && self.list <= self.number && !twice
    }
}

/// Everything that changes together. The server saves all of it, or nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    members: Vec<u8>,
    copy: Vec<u8>,
    older: Option<Vec<u8>>,
    backup: Option<Vec<u8>>,
    lists: Vec<(Id, Vec<u8>)>,
}

impl Change {
    /// For a device. `old` is the list that it has now, `new` the planned one,
    /// and `server` the newest members, from which `new` was made. To fill a new
    /// server, all three are the same list.
    ///
    /// `words` are needed when they are new. Without them, a new main key has no
    /// backup yet: remind the user until [`backup_name`] is the newest one.
    pub fn new(
        old: &DeviceList,
        new: &DeviceList,
        server: &Members,
        signing: &SigningKey,
        words: Option<&RecoveryKey>,
    ) -> Result<Self, CannotLock> {
        if words.is_none() && new.recovery() != Some(server.recovery) {
            return Err(CannotLock::WordsNeeded);
        }
        let older = (new.main() != old.main())
            .then(|| new.main_key()?.lock_older(old.main_key()?))
            .transpose()?;
        let lists = new
            .everybody()
            .map(|known| Ok((known.id.clone(), new.lock(signing, known)?)))
            .collect::<Result<_, CannotLock>>()?;
        Ok(Self {
            members: new.members()?.sign(signing)?,
            copy: new.copy_for_recovery()?,
            older,
            backup: words.map(|words| new.backup(words)).transpose()?,
            lists,
        })
    }

    /// For the server, with the members that count now.
    pub fn open_next(now: &Members, bytes: &[u8]) -> Result<(Self, Members), Refused> {
        let change = Self::from_bytes(bytes)?;
        let next = now.open_next(&change.members)?;
        change.check(&next, Some(now))?;
        Ok((change, next))
    }

    /// For the server, when the user starts it on the server itself. See
    /// [`Members::start`].
    pub fn open_start(bytes: &[u8]) -> Result<(Self, Members), Refused> {
        let change = Self::from_bytes(bytes)?;
        let members = Members::start(&change.members)?;
        change.check(&members, None)?;
        Ok((change, members))
    }

    /// The signed members, for the server to keep and to show.
    pub fn members(&self) -> &[u8] {
        &self.members
    }

    /// The copy of the list for a device that comes back with the words.
    pub fn copy(&self) -> &[u8] {
        &self.copy
    }

    /// The main key before the new one. See [`older_names`].
    pub fn older(&self) -> Option<&[u8]> {
        self.older.as_deref()
    }

    pub fn backup(&self) -> Option<&[u8]> {
        self.backup.as_deref()
    }

    /// A list for each device and machine, locked for this one only.
    pub fn lists(&self) -> &[(Id, Vec<u8>)] {
        &self.lists
    }

    pub fn list_for(&self, id: &Id) -> Option<&[u8]> {
        let mut lists = self.lists.iter();
        lists
            .find(|(other, _)| other == id)
            .map(|(_, list)| list.as_slice())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let space = 200
            + self
                .lists
                .iter()
                .map(|(_, list)| 20 + list.len())
                .sum::<usize>();
        let writer = Writer::with_space(space + self.members.len() + self.copy.len())
            .add(&[VERSION])
            .part(&self.members)
            .part(&self.copy)
            .part(self.older().unwrap_or_default())
            .part(self.backup().unwrap_or_default());
        let count = u16::try_from(self.lists.len()).expect("at most 200 lists");
        let writer = writer.add(&count.to_be_bytes());
        self.lists
            .iter()
            .fold(writer, |writer, (id, list)| writer.id(id).part(list))
            .finish_public()
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        check_size(bytes, MOST_CHANGE)?;
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let some = |part: &[u8]| (!part.is_empty()).then(|| part.to_vec());
        let members = reader.part()?.to_vec();
        let copy = reader.part()?.to_vec();
        let (older, backup) = (some(reader.part()?), some(reader.part()?));
        let count = u16::from_be_bytes(reader.array()?);
        if usize::from(count) > 2 * MOST_KNOWN {
            return Err(Refused::NotReadable);
        }
        let lists = (0..count)
            .map(|_| Ok((reader.id()?, reader.part()?.to_vec())))
            .collect::<Result<_, Refused>>()?;
        reader.end()?;
        Ok(Self {
            members,
            copy,
            older,
            backup,
            lists,
        })
    }

    /// Is everything there? The server cannot read the lists, but it sees when
    /// one is missing.
    fn check(&self, next: &Members, now: Option<&Members>) -> Result<(), Refused> {
        let everybody = next.devices.iter().chain(&next.machines);
        let all_lists = everybody
            .map(|member| &member.id)
            .eq(self.lists.iter().map(|(id, _)| id))
            && self.lists.iter().all(|(_, list)| !list.is_empty());
        let main_is_new = now.is_some_and(|now| now.main != next.main);
        let words_are_new = now.is_some_and(|now| now.recovery != next.recovery);
        let good_older = match &self.older {
            Some(older) => older_names(older)?.0 == next.main,
            None => !main_is_new,
        };
        let good_backup = match &self.backup {
            Some(backup) => backup_name(backup)? == next.main,
            None => !words_are_new,
        };
        (all_lists && good_older && good_backup && copy_name(&self.copy)? == next.main)
            .then_some(())
            .ok_or(Refused::NotComplete)
    }
}

/// `next` must be higher than `own`, but not too far.
pub(crate) fn check_number(own: u64, next: u64, is_same: impl Fn() -> bool) -> Result<(), Refused> {
    match next.checked_sub(own) {
        Some(0) if !is_same() => Err(Refused::TwoLists),
        None | Some(0) => Err(Refused::Older),
        Some(1..=MOST_STEPS) => Ok(()),
        Some(_) => Err(Refused::BadList),
    }
}

/// The main key stays, or its epoch goes up, by at most as much as the number.
pub(crate) fn main_fits(old: &KeyName, new: &KeyName, steps: u64, needs_new_main: bool) -> bool {
    match new.epoch().checked_sub(old.epoch()) {
        Some(0) => old == new && !needs_new_main,
        Some(up) => up <= steps,
        None => false,
    }
}

fn check_size(bytes: &[u8], most: usize) -> Result<(), Refused> {
    (bytes.len() <= most)
        .then_some(())
        .ok_or(Refused::NotReadable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        devices::Kind,
        testing::{Person, family, known, with_a_changed_bit},
    };

    fn change(by: &Person, next: &DeviceList) -> Vec<u8> {
        Change::new(&by.list, next, &by.server(), &by.keys.signing, None)
            .unwrap()
            .to_bytes()
    }

    /// The members of a list, signed by somebody who may not be in it.
    fn signed(members: &Members, by: &SigningKey) -> Vec<u8> {
        members.sign_with(by)
    }

    #[test]
    fn the_server_knows_what_everybody_may_do() {
        let ([mac, phone, _, vps], words) = family();
        let server = mac.server();
        let role = |signer| server.role(&signer);
        assert_eq!(role(phone.signer()), Some(Role::Device(&phone.known.id)));
        assert_eq!(role(vps.signer()), Some(Role::Machine(&vps.known.id)));
        assert_eq!(role(words.signer()), Some(Role::Words));
        assert_eq!(role(SigningKey::random().signer()), None);
        assert_eq!(server.main(), mac.list.main().name());
        assert_eq!((server.number(), server.list()), (4, 4));
    }

    #[test]
    fn a_stranger_cannot_tell_the_server_to_let_somebody_in() {
        let ([mut mac, phone, tablet, vps], _) = family();
        let server = mac.server();
        let next = mac.adds("friend").members().unwrap();
        // A stranger, and a machine that somebody took over.
        for signing in [&SigningKey::random(), &vps.keys.signing] {
            let refused = server.open_next(&signed(&next, signing));
            assert_eq!(refused, Err(Refused::UnknownDevice));
        }
        // It writes the name of the Mac on it.
        let mut lie = signed(&next, &vps.keys.signing);
        lie[1..33].copy_from_slice(&mac.signer().to_bytes());
        assert_eq!(server.open_next(&lie), Err(Refused::BadSignature));
        for bad in with_a_changed_bit(&signed(&next, &mac.keys.signing)) {
            assert!(server.open_next(&bad).is_err());
        }

        // The Mac removes the phone, and the server cuts it off.
        let before = signed(&server, &mac.keys.signing);
        let removed = mac.removes(&phone);
        let (_, server) = Change::open_next(&server, &change(&mac, &removed)).unwrap();
        assert_eq!(server.role(&phone.signer()), None);
        assert!(server.is_device(&tablet.signer()));
        // The phone cannot come back, and an older one does not count.
        let back = phone.adds("friend").members().unwrap();
        let refused = server.open_next(&signed(&back, &phone.keys.signing));
        assert_eq!(refused, Err(Refused::UnknownDevice));
        assert_eq!(server.open_next(&before), Err(Refused::Older));
        mac.list = removed;
        let newest = signed(&server, &mac.keys.signing);
        assert_eq!(server.open_next(&newest), Err(Refused::Older));
    }

    /// Each of these is signed by a good device that has a bad program.
    #[test]
    fn members_that_break_a_rule_are_refused() {
        let ([mac, phone, _, vps], _) = family();
        let server = mac.server();
        let good = mac.adds("watch").members().unwrap();
        let check = |change: &dyn Fn(&mut Members), why: Refused| {
            let mut bad = good.clone();
            change(&mut bad);
            let refused = server.open_next(&signed(&bad, &mac.keys.signing));
            assert_eq!(refused, Err(why), "{bad:?}");
        };
        let new_main = mac.list.with_new_main(&server).unwrap().main().name();
        let bad = || Refused::BadList;
        // The signer is missing, although there is a new main key.
        check(
            &|members| {
                members.devices.remove(0);
                members.main = new_main;
            },
            bad(),
        );
        // Nobody at all.
        check(&|members| members.devices.clear(), bad());
        // Somebody was removed, or the words are new, with the old main key.
        check(&|members| drop(members.devices.remove(1)), bad());
        check(
            &|members| members.recovery = SigningKey::random().signer(),
            bad(),
        );
        // Another main key with the same epoch.
        let other = DeviceList::first(known("x").1, &RecoveryKey::random());
        check(&|members| members.main = other.main().name(), bad());
        check(&|members| members.number = 4 + 1001, bad());
        check(&|members| members.number = u64::MAX, bad());
        check(&|members| members.list = 4, bad());
        // A device lets somebody in as if they had the words.
        let guest = known("guest").1.member();
        check(&|members| members.recovered = Some(guest.clone()), bad());
        // Somebody is in it twice, with only one thing the same.
        for place in [&phone.known, &vps.known] {
            let same_id = Member {
                id: place.id.clone(),
                ..known("x").1.member()
            };
            let same_signer = Member {
                signer: place.device.signer,
                ..known("x").1.member()
            };
            for new in [same_id, same_signer] {
                check(&|members| members.devices.push(new.clone()), bad());
                check(&|members| members.machines.push(new.clone()), bad());
            }
        }
        let words = Member {
            signer: server.recovery,
            ..known("x").1.member()
        };
        check(&|members| members.devices.push(words.clone()), bad());
        // One more than fits.
        let many = (0..=MOST_KNOWN - 4).map(|_| known("x").1.member());
        let many = many.collect::<Vec<_>>();
        check(
            &|members| members.devices.extend(many.clone()),
            Refused::NotReadable,
        );
        assert!(server.open_next(&signed(&good, &mac.keys.signing)).is_ok());
    }

    #[test]
    fn a_message_that_is_too_long_is_refused_before_anything_else() {
        let ([mac, ..], _) = family();
        let server = mac.server();
        // A shorter one is from an unknown device.
        let long = |length| vec![1; length];
        let refused = server.open_next(&long(MOST_MEMBERS));
        assert_eq!(refused, Err(Refused::UnknownDevice));
        let refused = server.open_next(&long(MOST_MEMBERS + 1));
        assert_eq!(refused, Err(Refused::NotReadable));
        assert!(Members::start(&long(MOST_MEMBERS + 1)).is_err());
        // The parts of this change are good, only its size is not.
        let mut change = Change::from_bytes(&change(&mac, &mac.adds("watch"))).unwrap();
        change.lists[0].1 = vec![1; MOST_CHANGE];
        let refused = Change::open_next(&server, &change.to_bytes());
        assert_eq!(refused, Err(Refused::NotReadable));
    }

    #[test]
    fn the_server_lets_only_one_of_two_changes_through() {
        let ([mac, phone, ..], _) = family();
        let first = change(&mac, &mac.adds("watch"));
        let second = change(&phone, &phone.adds("laptop"));
        let (_, server) = Change::open_next(&mac.server(), &first).unwrap();
        let refused = Change::open_next(&server, &second);
        assert_eq!(refused, Err(Refused::TwoLists));
    }

    #[test]
    fn a_change_has_everything_for_everybody() {
        let ([mac, phone, mut tablet, mut vps], words) = family();
        let next = mac.removes(&phone);
        let bytes = change(&mac, &next);
        let (change, server) = Change::open_next(&mac.server(), &bytes).unwrap();
        assert_eq!(change.to_bytes(), bytes);
        for person in [&mut tablet, &mut vps] {
            let list = change.list_for(&person.known.id).unwrap();
            person.get(list).unwrap();
            assert_eq!(person.list.number(), 5);
        }
        assert_eq!(change.list_for(&phone.known.id), None);
        let main = next.main_key().unwrap();
        let older = main.open_older(change.older().unwrap()).unwrap();
        assert_eq!(Ok(&older), mac.list.main_key());
        let copy = DeviceList::recover(main, change.copy()).unwrap();
        assert_eq!(copy, next);
        // The user did not type the words, so there is no backup yet.
        assert_eq!(change.backup(), None);
        let read = Members::read_accepted(change.members());
        assert_eq!(read.as_ref(), Ok(&server));

        let signing = &mac.keys.signing;
        let with_words = Change::new(&mac.list, &next, &mac.server(), signing, Some(&words));
        let backup = with_words.unwrap().backup().unwrap().to_vec();
        assert_eq!(backup_name(&backup), Ok(server.main()));
    }

    /// Saved completely or not at all: the server refuses a change that would
    /// leave somebody behind.
    #[test]
    fn a_change_with_a_missing_part_is_refused() {
        let ([mac, phone, ..], _) = family();
        let next = mac.removes(&phone);
        let good = Change::from_bytes(&change(&mac, &next)).unwrap();
        let before = change(&mac, &mac.adds("watch"));
        let before = Change::from_bytes(&before).unwrap();
        let other_older = {
            let other = DeviceList::first(known("x").1, &RecoveryKey::random());
            let other_next = other.with_new_main(&other.members().unwrap()).unwrap();
            let older = other_next.main_key().unwrap();
            older.lock_older(other.main_key().unwrap()).unwrap()
        };
        let check = |change: &dyn Fn(&mut Change)| {
            let mut bad = good.clone();
            change(&mut bad);
            let refused = Change::open_next(&mac.server(), &bad.to_bytes());
            assert_eq!(refused, Err(Refused::NotComplete));
        };
        check(&|change| drop(change.lists.pop()));
        check(&|change| change.lists.push((Id::random(), vec![1])));
        check(&|change| change.lists[0].0 = Id::random());
        check(&|change| change.lists[1].1.clear());
        check(&|change| change.older = None);
        check(&|change| change.older = Some(other_older.clone()));
        // The copy for the old main key.
        check(&|change| change.copy = before.copy.clone());
        assert!(Change::open_next(&mac.server(), &good.to_bytes()).is_ok());
        let mut empty = good.clone();
        empty.copy.clear();
        assert!(Change::open_next(&mac.server(), &empty.to_bytes()).is_err());
    }

    #[test]
    fn new_words_need_a_backup() {
        let ([mac, ..], old_words) = family();
        let words = RecoveryKey::random();
        let server = mac.server();
        let next = mac.list.with_new_words(&words, &server).unwrap();
        let make = |words| Change::new(&mac.list, &next, &server, &mac.keys.signing, words);
        assert_eq!(make(None), Err(CannotLock::WordsNeeded));
        assert_eq!(make(Some(&old_words)), Err(CannotLock::OtherWords));
        let good = make(Some(&words)).unwrap();
        let mut bad = good.clone();
        bad.backup = None;
        let refused = Change::open_next(&server, &bad.to_bytes());
        assert_eq!(refused, Err(Refused::NotComplete));
        bad.backup = Some(mac.list.backup(&old_words).unwrap());
        let refused = Change::open_next(&server, &bad.to_bytes());
        assert_eq!(refused, Err(Refused::NotComplete));
        let (_, server) = Change::open_next(&server, &good.to_bytes()).unwrap();
        assert_eq!(server.role(&words.signer()), Some(Role::Words));
        assert_eq!(server.role(&old_words.signer()), None);
    }

    #[test]
    fn the_words_let_one_device_in_and_give_no_control() {
        let ([mac, _, tablet, _], words) = family();
        let server = mac.server();
        let (thief, new) = known("thief");
        let member = new.member();
        let refused = server.with_words(&RecoveryKey::random(), member.clone());
        assert_eq!(refused, Err(CannotLock::OtherWords));
        let refused = server.with_words(&words, tablet.known.member());
        assert_eq!(refused, Err(CannotLock::AlreadyKnown));
        let let_in = server.with_words(&words, member.clone()).unwrap();
        let server = server.open_next(&let_in).unwrap();
        let role = server.role(&member.signer);
        assert_eq!(role, Some(Role::Recovered(&member.id)));
        assert_eq!((server.number(), server.list()), (5, 4));

        // Every other device sees it.
        let seen = tablet.list.check_members(&let_in).unwrap();
        assert_eq!(seen.recovered(), Some(&member));
        // It can neither change the members nor let more people in.
        let mut own = mac.adds("friend").members().unwrap();
        (own.number, own.list) = (6, 6);
        let refused = server.open_next(&signed(&own, &thief.signing));
        assert_eq!(refused, Err(Refused::UnknownDevice));
        // The words themselves change nothing else.
        for change in [
            |members: &mut Members| drop(members.devices.remove(1)),
            |members: &mut Members| drop(members.machines.pop()),
            |members: &mut Members| members.devices.push(known("x").1.member()),
            |members: &mut Members| members.recovery = SigningKey::random().signer(),
            |members: &mut Members| members.recovered = None,
            |members: &mut Members| members.list = 5,
        ] {
            let mut bad = server.clone();
            bad.number += 1;
            change(&mut bad);
            let refused = server.open_next(&signed(&bad, &words.signing()));
            assert_eq!(refused, Err(Refused::BadList));
        }

        // The user says that it was somebody else, and takes new words.
        let new_words = RecoveryKey::random();
        let next = tablet.list.with_new_words(&new_words, &seen).unwrap();
        assert_eq!(next.number(), 6);
        let signing = &tablet.keys.signing;
        let change = Change::new(&tablet.list, &next, &seen, signing, Some(&new_words));
        let change = change.unwrap().to_bytes();
        let (_, server) = Change::open_next(&server, &change).unwrap();
        assert_eq!(server.role(&member.signer), None);
        assert_eq!(server.role(&words.signer()), None);
    }

    /// The new phone of the user came in with the words. The Mac adds it.
    #[test]
    fn a_device_that_came_in_with_the_words_can_become_a_normal_one() {
        let ([mac, ..], words) = family();
        let (_, new) = known("new phone");
        let let_in = mac.server().with_words(&words, new.member()).unwrap();
        let seen = mac.list.check_members(&let_in).unwrap();
        let next = mac.list.with(Kind::Device, new.clone(), &seen).unwrap();
        let change = Change::new(&mac.list, &next, &seen, &mac.keys.signing, None);
        let (_, server) = Change::open_next(&seen, &change.unwrap().to_bytes()).unwrap();
        let role = server.role(&new.device.signer);
        assert_eq!(role, Some(Role::Device(&new.id)));
        assert_eq!(server.recovered(), None);
    }

    /// The server says that everybody but the Mac was removed.
    #[test]
    fn a_device_does_not_believe_the_server_alone() {
        let ([mac, phone, ..], _) = family();
        let mut made_up = mac.server();
        made_up.number = 5;
        made_up.list = 5;
        made_up.devices.truncate(1);
        made_up.machines.clear();
        made_up.main = mac.removes(&phone).main().name();
        let by_server = signed(&made_up, &SigningKey::random());
        let refused = mac.list.check_members(&by_server);
        assert_eq!(refused, Err(Refused::UnknownDevice));
        // Its own newest ones are fine, and older ones are noticed.
        let own = signed(&mac.server(), &phone.keys.signing);
        assert_eq!(mac.list.check_members(&own), Ok(mac.server()));
        let mut newer = mac.list;
        newer = newer.with_new_main(&newer.members().unwrap()).unwrap();
        assert_eq!(newer.check_members(&own), Err(Refused::Older));
    }

    /// Not even from the own database: nobody could change such members again.
    #[test]
    fn members_without_any_device_are_never_read() {
        let ([mac, ..], _) = family();
        let mut empty = mac.server();
        assert!(Members::read_accepted(&signed(&empty, &mac.keys.signing)).is_ok());
        empty.devices.clear();
        let refused = Members::read_accepted(&signed(&empty, &mac.keys.signing));
        assert_eq!(refused, Err(Refused::BadList));
        let mut lie = mac.server();
        lie.list = lie.number + 1;
        let refused = Members::read_accepted(&signed(&lie, &mac.keys.signing));
        assert_eq!(refused, Err(Refused::BadList));
    }

    #[test]
    fn a_new_server_takes_any_number_but_only_from_a_device_in_it() {
        let ([mac, phone, ..], words) = family();
        let mut list = mac.server();
        (list.number, list.list) = (1004, 1004);
        let good = signed(&list, &mac.keys.signing);
        assert_eq!(Members::start(&good), Ok(list.clone()));
        for by in [&SigningKey::random(), &words.signing()] {
            let refused = Members::start(&signed(&list, by));
            assert_eq!(refused, Err(Refused::UnknownDevice));
        }
        // The Mac fills a new server with everything.
        let signing = &mac.keys.signing;
        let change = Change::new(&mac.list, &mac.list, &mac.server(), signing, Some(&words));
        let change = change.unwrap().to_bytes();
        let (change, server) = Change::open_start(&change).unwrap();
        assert_eq!(server, mac.server());
        assert_eq!(change.lists().len(), 4);
        assert!(server.is_device(&phone.signer()));
        let mut bad = change;
        bad.lists.pop();
        let refused = Change::open_start(&bad.to_bytes());
        assert_eq!(refused, Err(Refused::NotComplete));
    }
}
