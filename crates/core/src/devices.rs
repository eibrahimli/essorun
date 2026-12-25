//! Who belongs to the user: the list of all devices and machines.
//!
//! There is one list. Every device and every machine has a copy, and the server
//! has a small part of it ([`crate::members`]). A change is always a whole new
//! list with a higher number: a new device, a removed one, a new main key, new
//! words. It is signed by a device and locked for one receiver, so a machine
//! that was off for weeks can still get it. Nothing in it depends on a clock.
//!
//! # Formats
//!
//! A list on its way is a letter (see [`crate::command`]) with the label
//! `essorun/device-list/1`. Its content:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 16 | origin: made up with the first list, and then always the same |
//! | 8 | number |
//! | 1 | for whom: 1 is a machine, 2 a device |
//! | 40 | epoch (8) and main key (32): the public half for a machine |
//! | 2, and for each one 83 to 482 | the devices: id (16), signer (32), receiver (32), name (2 + 1 to 400) |
//! | 2, and for each one 83 to 482 | only for a device: the machines, in the same way |
//! | 2, and for each one 51 to 450 | only for a device: former machines: id (16), signer (32), name |
//! | 32 | only for a device: the signer of the 24 words |
//!
//! [`DeviceList::to_secret_bytes`] is the version (1) and the same content. At
//! most 100 devices, 100 machines and 100 former machines fit in.
//!
//! A confirmation, [`DeviceList::confirm`], 121 bytes. The server can read it:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 64 | signature, over the label `essorun/list-confirmed/1` and the rest |
//! | 16 | id of the one that confirms |
//! | 8 | number of the list that it has |
//! | 32 | SHA-256 of the label `essorun/list-hash/1`, with its length, and the content above. The public half stands for the main key |
//!
//! # When a new list counts
//!
//! [`DeviceList::open_next`] is called on the list that somebody has now. The
//! new one counts only when all of this is true:
//!
//! - A device of the **present** list signed it, for this receiver.
//! - It has the same origin. So after a new start, no older list ever counts
//!   again, whoever signed it.
//! - Its number is higher, by at most 1,000.
//! - The main key is the same, or its epoch is higher, by at most as much as the
//!   number. So nobody can push one of them to the end, where no next one fits.
//! - When a device is missing, or the words are new, there is a new main key.
//! - The signer is still in it. Somebody else must remove a device, because
//!   whoever makes the new main key also knows it.
//! - A machine is never one of the devices, and nobody is in it twice.
//!
//! # How a device changes the list
//!
//! 1. Get the signed [`Members`] that are new from the server, one after the
//!    other, and check them with [`DeviceList::check_members`]. When they belong
//!    to a newer list, get that list first.
//! 2. Make the next list, for example with [`DeviceList::without`], and save it
//!    as planned. It can hold a new main key that nobody else has.
//! 3. Make a [`Change`](crate::members::Change) of it, and send it to the server.
//!    The server saves all of it or nothing. When it refuses because somebody
//!    else was faster, forget the planned list and begin again.
//! 4. Now the planned list counts. After a crash, go on here when the server
//!    already has its number.
//! 5. Wait for the confirmation of everybody, and check each one with
//!    [`DeviceList::check_confirmation`]. **Show the user who has not confirmed
//!    yet.** Until then, a removed device still counts there.
//!
//! When the server has newer members and cannot give the list for them, some
//! machines may have it and others not. [`DeviceList::go_on`] makes a list that
//! all of them accept.
//!
//! # A lost device
//!
//! After a machine knows the removal, nothing from the lost device counts there,
//! also nothing that it signed before. Until then, the lost device is as good as
//! any other for that machine. When somebody has the unlocked device **and** the
//! server, they can use that time: the device signs a list of its own, and the
//! machine accepts it. That list can be the same as before, only with a higher
//! number. Then the machine still works for the user as always, and also for the
//! lost device. **Nobody sees that by using the machine.** The number alone does
//! not show it either, because the lost device can choose it.
//!
//! So each machine confirms the number **and** the hash of its list, signed. When
//! they are not the ones that the device has ([`Agreement::Different`], or
//! [`Agreement::Ahead`] and nobody can give the newer list), the user must pair
//! this machine again. An honest server prevents all of this, because it cuts the
//! lost device off at once and gives out only lists that belong to its members.
//!
//! # A former machine
//!
//! A removed machine stays in the list as a former one, with its signer. So its
//! history can still be checked. [`DeviceList::signer_of`] takes the present
//! machine first. So when a machine gets new keys and keeps its id, it makes new
//! session keys and sends its sessions once more, and whoever has its old keys
//! can no longer write in them. A machine that lost its data takes a new id.
//!
//! # Starting again
//!
//! Without a present list, there is only one way to get one: a
//! [`Welcome`](crate::pairing::Welcome), with a code that was made or typed on
//! the machine itself. So a user who lost all devices logs in to the machine and
//! pairs it again. The new list replaces the old one, whatever its number is.
//! Nothing that comes from the server may ever start this, and an agent must not
//! be able to start it either.
//!
//! With the 24 words, a new device gets the main key and the old list, so it can
//! read and check the whole history at once. For the machines it is a stranger.
//! When another device still exists, that one adds it. Otherwise it makes a new
//! list with [`DeviceList::start_again`], and the user pairs each machine again.

use std::collections::HashSet;

use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    id::Id,
    keys::{DeviceId, DeviceKeys, MainKey, MainPublic, Receiver, Signer, SigningKey},
    letter,
    lock::hash,
    members::{Member, Members, check_number, main_fits},
    name::Name,
    recovery::RecoveryKey,
    sign::{Label, Signature},
};

const LIST: Label = Label::new("essorun/device-list/1");
const LIST_HASH: Label = Label::new("essorun/list-hash/1");
const CONFIRMED: Label = Label::new("essorun/list-confirmed/1");

/// Enough for one user, and small enough to lock the list for each one.
pub(crate) const MOST_KNOWN: usize = 100;
/// One entry of a list: id, keys and name.
pub(crate) const KNOWN: usize = ID + 64 + 2 + 4 * Name::MOST_LETTERS;

/// What somebody is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Runs agents. It can open only its own sessions, and gives no orders.
    Machine = 1,
    /// Belongs to the user, can open everything, and gives orders.
    Device = 2,
}

/// Somebody that belongs to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub id: Id,
    pub device: DeviceId,
    pub name: Name,
}

impl Known {
    /// The part that the server knows.
    pub fn member(&self) -> Member {
        Member {
            id: self.id.clone(),
            signer: self.device.signer,
        }
    }
}

/// A machine that was removed. Good only for reading what it wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Former {
    pub id: Id,
    pub signer: Signer,
    pub name: Name,
}

/// Everybody that belongs to the user, as one of them knows it.
///
/// Every list that exists follows the rules, because only the functions here
/// can make one. So a saved list can always be read back.
#[derive(Debug, PartialEq, Eq)]
pub struct DeviceList {
    origin: Id,
    number: u64,
    devices: Vec<Known>,
    view: View,
}

/// A machine sees less than a device.
#[derive(Debug, PartialEq, Eq)]
enum View {
    Machine(MainPublic),
    Device(Box<Private>),
}

#[derive(Debug, PartialEq, Eq)]
struct Private {
    main: MainKey,
    machines: Vec<Known>,
    former: Vec<Former>,
    recovery: Signer,
}

/// What a confirmation says about the list of somebody else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    /// It has exactly this list.
    Same,
    /// It has an older one. Send it this one again.
    Behind,
    /// It has a newer one. Get that one from the server first. When nobody can
    /// give it, this is the same as [`Different`](Self::Different).
    Ahead,
    /// It has another list with the same number. Tell the user: "Pair this
    /// machine again. Somebody else may still have access to it."
    Different,
}

/// Reading.
impl DeviceList {
    pub fn number(&self) -> u64 {
        self.number
    }

    /// The public half of the main key.
    pub fn main(&self) -> MainPublic {
        match &self.view {
            View::Machine(main) => *main,
            View::Device(own) => own.main.public(),
        }
    }

    /// Only a device has it.
    pub fn main_key(&self) -> Result<&MainKey, CannotLock> {
        self.private().map(|own| &own.main)
    }

    pub fn devices(&self) -> &[Known] {
        &self.devices
    }

    /// The devices whose commands count. Nobody else may be added to them.
    pub fn signers(&self) -> Vec<Signer> {
        self.devices
            .iter()
            .map(|known| known.device.signer)
            .collect()
    }

    /// Empty on a machine. It does not need to know the others.
    pub fn machines(&self) -> &[Known] {
        self.private().map_or(&[], |own| &own.machines)
    }

    pub fn former(&self) -> &[Former] {
        self.private().map_or(&[], |own| &own.former)
    }

    /// The signer of the 24 words that belong to this list.
    pub fn recovery(&self) -> Option<Signer> {
        self.private().ok().map(|own| own.recovery)
    }

    /// Who wrote the entries and envelopes of this machine? A former machine
    /// counts only when no present one has its id.
    pub fn signer_of(&self, machine: &Id) -> Option<Signer> {
        let present = self.machines().iter().find(|known| known.id == *machine);
        let former = || self.former().iter().find(|former| former.id == *machine);
        present
            .map(|known| known.device.signer)
            .or_else(|| former().map(|former| former.signer))
    }

    pub(crate) fn kind(&self) -> Kind {
        match self.view {
            View::Machine(_) => Kind::Machine,
            View::Device(_) => Kind::Device,
        }
    }

    pub(crate) fn everybody(&self) -> impl Iterator<Item = &Known> {
        self.devices.iter().chain(self.machines())
    }

    fn private(&self) -> Result<&Private, CannotLock> {
        match &self.view {
            View::Device(own) => Ok(own),
            View::Machine(_) => Err(CannotLock::OtherKind),
        }
    }
}

/// Changing. `server` is always the newest [`Members`] of the server, after
/// [`check_members`](DeviceList::check_members). The next list gets a number
/// after both, and is refused when this device does not have the newest list.
impl DeviceList {
    /// For the very first device, with the 24 words that the user just got.
    /// Makes the main key.
    pub fn first(this: Known, words: &RecoveryKey) -> Self {
        Self {
            origin: Id::random(),
            number: 1,
            devices: vec![this],
            view: View::Device(Box::new(Private {
                main: MainKey::random(),
                machines: Vec::new(),
                former: Vec::new(),
                recovery: words.signer(),
            })),
        }
    }

    /// Adds somebody. The main key stays. A former machine can come back, with
    /// the same or with new keys.
    pub fn with(&self, kind: Kind, new: Known, server: &Members) -> Result<Self, CannotLock> {
        let mut next = self.next(server)?;
        let was_machine = |former: &Former| former.signer == new.device.signer;
        if self.everybody().any(|known| clash(known, &new))
            || (kind == Kind::Device && self.former().iter().any(was_machine))
        {
            return Err(CannotLock::AlreadyKnown);
        }
        let (devices, own) = next.parts()?;
        let list = match kind {
            Kind::Machine => &mut own.machines,
            Kind::Device => devices,
        };
        if list.len() >= MOST_KNOWN {
            return Err(CannotLock::TooLarge);
        }
        list.push(new);
        Ok(next)
    }

    /// Removes somebody. When it was a device, there is a new main key. A machine
    /// never knew the main key, and becomes a former one.
    pub fn without(&self, gone: &Signer, server: &Members) -> Result<Self, CannotLock> {
        let mut next = self.next(server)?;
        let is_gone = |known: &Known| known.device.signer == *gone;
        let is_device = self.devices.iter().any(is_gone);
        if !is_device && !self.machines().iter().any(is_gone) {
            return Err(CannotLock::NotInList);
        }
        let (devices, own) = next.parts()?;
        devices.retain(|known| !is_gone(known));
        if devices.is_empty() {
            return Err(CannotLock::LastDevice);
        }
        if is_device {
            own.main = own.main.next_after(server.main().epoch());
        }
        own.retire(is_gone);
        Ok(next)
    }

    /// The same devices with a new main key.
    pub fn with_new_main(&self, server: &Members) -> Result<Self, CannotLock> {
        let mut next = self.next(server)?;
        let (_, own) = next.parts()?;
        own.main = own.main.next_after(server.main().epoch());
        Ok(next)
    }

    /// New words, and always a new main key too. The old words open nothing that
    /// is written from now on.
    pub fn with_new_words(
        &self,
        words: &RecoveryKey,
        server: &Members,
    ) -> Result<Self, CannotLock> {
        let mut next = self.with_new_main(server)?;
        next.parts()?.1.recovery = words.signer();
        Ok(next)
    }

    /// When the server has members for a newer list, and nobody can give that
    /// list: the device that made it was lost, and some machines may have it.
    ///
    /// Everybody who is missing in the members was removed, so they are left out
    /// here too. Whoever is new there is left out as well, because only the lost
    /// device knew them: pair them again. There is a new main key with an epoch
    /// above both, so everybody accepts this list.
    pub fn go_on(&self, server: &Members, signing: &SigningKey) -> Result<Self, CannotLock> {
        if self.is_current(server)? || server.list() < self.number {
            return Err(CannotLock::NotNeeded);
        }
        if !server.is_device(&signing.signer()) {
            return Err(CannotLock::NotInList);
        }
        let mut next = self.after(server)?;
        let (devices, own) = next.parts()?;
        devices.retain(|known| server.devices().contains(&known.member()));
        own.retire(|known| !server.machines().contains(&known.member()));
        own.main = own.main.next_after(server.main().epoch());
        own.recovery = server.recovery();
        Ok(next)
    }

    /// For a device that came back with the 24 words, when no other device is
    /// left. `self` is the list from [`DeviceList::recover`]. The new list has
    /// only this device in it, and all machines become former ones, until the
    /// user pairs them again.
    pub fn start_again(
        &self,
        this: Known,
        words: &RecoveryKey,
        server: &Members,
    ) -> Result<Self, CannotLock> {
        if self.recovery() != Some(words.signer()) {
            return Err(CannotLock::OtherWords);
        }
        if self.everybody().any(|known| clash(known, &this)) {
            return Err(CannotLock::AlreadyKnown);
        }
        let mut next = self.after(server)?;
        next.origin = Id::random();
        let (devices, own) = next.parts()?;
        *devices = vec![this];
        own.retire(|_| true);
        own.main = own.main.next_after(server.main().epoch());
        Ok(next)
    }

    /// The part for the server.
    pub fn members(&self) -> Result<Members, CannotLock> {
        let own = self.private()?;
        let members = |list: &[Known]| list.iter().map(Known::member).collect();
        Ok(Members::of_list(
            self.number,
            own.main.public().name(),
            own.recovery,
            members(&self.devices),
            members(&own.machines),
        ))
    }

    /// Checks what the server says about its members, before anything is done
    /// with it. The server could make them up, or keep somebody secret.
    ///
    /// Look at [`Members::recovered`] too: somebody came in with the 24 words.
    ///
    /// When nobody can give the list for these, open the members after them with
    /// [`Members::open_next`], and use the last ones for [`Self::go_on`].
    pub fn check_members(&self, signed: &[u8]) -> Result<Members, Refused> {
        let own = self.members().map_err(|_| Refused::OtherKind)?;
        own.open_same_or_next(signed)
    }

    /// The next list, when this device has the newest one.
    fn next(&self, server: &Members) -> Result<Self, CannotLock> {
        if !self.is_current(server)? {
            return Err(CannotLock::OldList);
        }
        self.after(server)
    }

    fn is_current(&self, server: &Members) -> Result<bool, CannotLock> {
        Ok(server.belong_to(&self.members()?))
    }

    fn after(&self, server: &Members) -> Result<Self, CannotLock> {
        let own = self.private()?;
        Ok(Self {
            origin: self.origin.clone(),
            number: self.number.max(server.number()) + 1,
            devices: self.devices.clone(),
            view: View::Device(Box::new(Private {
                main: own.main.copy(),
                machines: own.machines.clone(),
                former: own.former.clone(),
                recovery: own.recovery,
            })),
        })
    }

    fn parts(&mut self) -> Result<(&mut Vec<Known>, &mut Private), CannotLock> {
        match &mut self.view {
            View::Device(own) => Ok((&mut self.devices, own)),
            View::Machine(_) => Err(CannotLock::OtherKind),
        }
    }
}

impl Private {
    /// Makes former machines of these. The newest signer of an id counts, and the
    /// oldest entries make place for new ones, so a removal always works.
    fn retire(&mut self, is_gone: impl Fn(&Known) -> bool) {
        let gone = self.machines.extract_if(.., |known| is_gone(known));
        for Known { id, device, name } in gone.collect::<Vec<_>>() {
            self.former.retain(|former| former.id != id);
            self.former.push(Former {
                id,
                signer: device.signer,
                name,
            });
        }
        let too_many = self.former.len().saturating_sub(MOST_KNOWN);
        self.former.drain(..too_many);
    }
}

/// Sending, opening and confirming.
impl DeviceList {
    /// Locks the list for one device or machine in it. Which one of both it is
    /// comes from the list, so a machine never gets the main key by mistake.
    /// Others get it only as a part of a [`Change`](crate::members::Change).
    pub(crate) fn lock(&self, signing: &SigningKey, to: &Known) -> Result<Vec<u8>, CannotLock> {
        if !self.signers().contains(&signing.signer()) {
            return Err(CannotLock::OtherSigner);
        }
        let content = self.view_for(to)?.content();
        letter::lock(LIST, signing, &to.device.receiver, &content)
    }

    /// Opens a newer list. `self` is the one that counts now, and `keys` are the
    /// own ones. Also gives back who made it, to show it to the user.
    ///
    /// Save the new list before anything is done with it, and then send a
    /// [`confirm`](Self::confirm). After a refused one, send it again too: the
    /// last one may have been lost.
    pub fn open_next(&self, keys: &DeviceKeys, locked: &[u8]) -> Result<(Self, Signer), Refused> {
        let (by, content) = letter::open(LIST, &keys.lock, &self.signers(), locked)?;
        let mut reader = Reader::new(&content);
        let next = Self::read(&mut reader)?;
        reader.end()?;
        if next.kind() != self.kind() {
            return Err(Refused::OtherKind);
        }
        if next.origin != self.origin {
            return Err(Refused::BadList);
        }
        check_number(self.number, next.number, || *self == next)?;
        let is_in = |device: &DeviceId| next.devices.iter().any(|known| known.device == *device);
        let removed = self.devices.iter().any(|known| !is_in(&known.device));
        let needs_new_main = removed || next.recovery() != self.recovery();
        let good = next.signers().contains(&by)
            && is_in(&keys.id()) == (next.kind() == Kind::Device)
            && main_fits(
                &self.main().name(),
                &next.main().name(),
                next.number - self.number,
                needs_new_main,
            );
        good.then_some((next, by)).ok_or(Refused::BadList)
    }

    /// Says which list somebody has, for the devices of the user. The server
    /// keeps the newest one of each. A machine also gives it in the answer to
    /// "is everything all right", because an old one could be sent again.
    pub fn confirm(&self, own: &Id, signing: &SigningKey) -> Vec<u8> {
        let content = Writer::with_space(ID + 40)
            .id(own)
            .add(&self.number.to_be_bytes())
            .add(&self.hash())
            .finish_public();
        Writer::with_space(65 + content.len())
            .add(&[VERSION])
            .add(&signing.sign(CONFIRMED, &content).to_bytes())
            .add(&content)
            .finish_public()
    }

    /// Compares the list of somebody else with this one. Also gives back who it
    /// is. A number alone proves nothing: a removed device can choose it.
    pub fn check_confirmation(&self, bytes: &[u8]) -> Result<(Id, Agreement), Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let signature = Signature::from_bytes(reader.array()?);
        let content = reader.rest();
        let mut reader = Reader::new(content);
        let id = reader.id()?;
        let number = u64::from_be_bytes(reader.array()?);
        let hash: [u8; 32] = reader.array()?;
        reader.end()?;
        let who = self
            .everybody()
            .find(|known| known.id == id)
            .ok_or(Refused::UnknownDevice)?;
        who.device.signer.check(CONFIRMED, content, &signature)?;
        let expected = self.view_for(who).map_err(|_| Refused::OtherKind)?.hash();
        let agreement = match number.cmp(&self.number) {
            std::cmp::Ordering::Less => Agreement::Behind,
            std::cmp::Ordering::Greater => Agreement::Ahead,
            std::cmp::Ordering::Equal if hash == expected => Agreement::Same,
            std::cmp::Ordering::Equal => Agreement::Different,
        };
        Ok((id, agreement))
    }

    /// To save it. On a device, the main key is inside (decision 0031).
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        self.write(self.space().add(&[VERSION]), false).finish()
    }

    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let list = Self::read(&mut reader)?;
        reader.end()?;
        Ok(list)
    }

    /// What somebody in the list may know. Id, signer and receiver must all be
    /// the ones in the list: somebody else could use the signer of a known phone
    /// together with their own receiver.
    pub(crate) fn view_for(&self, to: &Known) -> Result<Self, CannotLock> {
        let is_in = |list: &[Known]| {
            list.iter()
                .any(|known| known.id == to.id && known.device == to.device)
        };
        let own = self.private()?;
        let view = if is_in(&self.devices) {
            View::Device(Box::new(Private {
                main: own.main.copy(),
                machines: own.machines.clone(),
                former: own.former.clone(),
                recovery: own.recovery,
            }))
        } else if is_in(&own.machines) {
            View::Machine(own.main.public())
        } else {
            return Err(CannotLock::NotInList);
        };
        Ok(Self {
            origin: self.origin.clone(),
            number: self.number,
            devices: self.devices.clone(),
            view,
        })
    }

    /// The content for a letter, and for a welcome.
    pub(crate) fn content(&self) -> Zeroizing<Vec<u8>> {
        self.write(self.space(), false).finish()
    }

    fn hash(&self) -> [u8; 32] {
        hash(LIST_HASH, &self.write(self.space(), true).finish())
    }

    fn write(&self, writer: Writer, only_public: bool) -> Writer {
        let writer = writer
            .id(&self.origin)
            .add(&self.number.to_be_bytes())
            .add(&[self.kind() as u8]);
        let writer = match &self.view {
            View::Device(own) if !only_public => own.main.write(writer),
            _ => self.main().write(writer),
        };
        let writer = write_list(writer, &self.devices, write_known);
        let View::Device(own) = &self.view else {
            return writer;
        };
        let writer = write_list(writer, &own.machines, write_known);
        write_list(writer, &own.former, |writer, former| {
            writer
                .id(&former.id)
                .add(&former.signer.to_bytes())
                .name(&former.name)
        })
        .add(&own.recovery.to_bytes())
    }

    /// Reads a list that makes sense by itself. Whether it counts is another
    /// question.
    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        let origin = reader.id()?;
        let number = read_number(reader)?;
        let list = match read_kind(reader)? {
            Kind::Machine => {
                let main = MainPublic::read(reader)?;
                Self {
                    origin,
                    number,
                    devices: read_list(reader, read_known)?,
                    view: View::Machine(main),
                }
            }
            Kind::Device => {
                let main = MainKey::read(reader)?;
                Self {
                    origin,
                    number,
                    devices: read_list(reader, read_known)?,
                    view: View::Device(Box::new(Private {
                        main,
                        machines: read_list(reader, read_known)?,
                        former: read_list(reader, read_former)?,
                        recovery: read_signer(reader)?,
                    })),
                }
            }
        };
        list.makes_sense().then_some(list).ok_or(Refused::BadList)
    }

    /// At least one device, and nobody twice.
    fn makes_sense(&self) -> bool {
        let count = self.everybody().count();
        let ids: HashSet<_> = self.everybody().map(|known| &known.id).collect();
        let signers: HashSet<_> = self.everybody().map(|known| known.device.signer).collect();
        let receivers: HashSet<_> = self
            .everybody()
            .map(|known| known.device.receiver)
            .collect();
        !self.devices.is_empty()
            && ids.len() == count
            && signers.len() == count
            && receivers.len() == count
            && self
                .recovery()
                .is_none_or(|words| !signers.contains(&words))
    }

    fn space(&self) -> Writer {
        let known = self.everybody().count() + self.former().len();
        Writer::with_space(200 + known * KNOWN)
    }
}

fn clash(one: &Known, other: &Known) -> bool {
    one.id == other.id
        || one.device.signer == other.device.signer
        || one.device.receiver == other.device.receiver
}

fn write_known(writer: Writer, known: &Known) -> Writer {
    writer
        .id(&known.id)
        .add(&known.device.signer.to_bytes())
        .add(&known.device.receiver.to_bytes())
        .name(&known.name)
}

fn read_known(reader: &mut Reader<'_>) -> Result<Known, Refused> {
    Ok(Known {
        id: reader.id()?,
        device: DeviceId {
            signer: read_signer(reader)?,
            receiver: read_receiver(reader)?,
        },
        name: reader.name()?,
    })
}

fn read_former(reader: &mut Reader<'_>) -> Result<Former, Refused> {
    Ok(Former {
        id: reader.id()?,
        signer: read_signer(reader)?,
        name: reader.name()?,
    })
}

/// Far more than anybody can reach in steps of 1,000. So there is always a next
/// number.
pub(crate) fn read_number(reader: &mut Reader<'_>) -> Result<u64, Refused> {
    let number = u64::from_be_bytes(reader.array()?);
    (number <= u64::MAX / 2)
        .then_some(number)
        .ok_or(Refused::BadList)
}

pub(crate) fn read_receiver(reader: &mut Reader<'_>) -> Result<Receiver, Refused> {
    Receiver::from_bytes(reader.array()?).map_err(|_| Refused::NotReadable)
}

pub(crate) fn read_signer(reader: &mut Reader<'_>) -> Result<Signer, Refused> {
    Signer::from_bytes(reader.array()?).map_err(|_| Refused::NotReadable)
}

pub(crate) fn read_kind(reader: &mut Reader<'_>) -> Result<Kind, Refused> {
    match reader.array()? {
        [1] => Ok(Kind::Machine),
        [2] => Ok(Kind::Device),
        _ => Err(Refused::NotReadable),
    }
}

/// The number of entries (2 bytes), and then each one.
pub(crate) fn write_list<T>(
    writer: Writer,
    list: &[T],
    write: impl Fn(Writer, &T) -> Writer,
) -> Writer {
    let count = u16::try_from(list.len()).expect("a list has at most 100 entries");
    list.iter().fold(writer.add(&count.to_be_bytes()), write)
}

pub(crate) fn read_list<'a, T>(
    reader: &mut Reader<'a>,
    read: impl Fn(&mut Reader<'a>) -> Result<T, Refused>,
) -> Result<Vec<T>, Refused> {
    let count = u16::from_be_bytes(reader.array()?);
    if usize::from(count) > MOST_KNOWN {
        return Err(Refused::NotReadable);
    }
    (0..count).map(|_| read(reader)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entry::{Context, Kind as Content, SealedEntry},
        envelope::SessionEnvelope,
        keys::SessionKey,
        members::Change,
        pairing::{Offer, PairingCode, Welcome},
        testing::{Person, family, known, with_a_changed_bit},
    };

    /// Locks a list for somebody, as a bad program could do it.
    fn forge(by: &Person, list: &DeviceList, to: &Person) -> Vec<u8> {
        let receiver = &to.known.device.receiver;
        letter::lock(LIST, &by.keys.signing, receiver, &list.content()).unwrap()
    }

    /// The same list with another number, as any device can make it.
    fn renumbered(list: &DeviceList, number: u64) -> DeviceList {
        let mut copy = DeviceList::from_secret_bytes(&list.to_secret_bytes()).unwrap();
        copy.number = number;
        copy
    }

    fn own(list: &mut DeviceList) -> &mut Private {
        list.parts().unwrap().1
    }

    #[test]
    fn a_machine_that_was_off_gets_all_changes() {
        let ([mut mac, phone, tablet, mut vps], _) = family();
        for next in [
            |mac: &Person, phone: &Person| mac.removes(phone),
            |mac: &Person, _: &Person| mac.adds("new phone"),
        ] {
            let next = next(&mac, &phone);
            assert_eq!(vps.get(&mac.send(&next, &vps)), Ok(mac.signer()));
            mac.list = next;
        }
        assert_eq!((vps.list.number, vps.list.main().epoch), (6, 2));
        assert_eq!(vps.list.devices, mac.list.devices);
        assert!(!vps.list.signers().contains(&phone.signer()));
        assert!(vps.list.signers().contains(&tablet.signer()));
        // It gets the public half of the main key, and nothing about the others.
        assert_eq!(vps.list.view, View::Machine(mac.list.main()));
        assert_eq!(vps.list.main_key(), Err(CannotLock::OtherKind));
        assert!(vps.list.machines().is_empty() && vps.list.former().is_empty());
        assert_eq!(vps.list.recovery(), None);
    }

    #[test]
    fn all_devices_get_the_same_list_and_the_main_key() {
        let ([mac, phone, mut tablet, _], _) = family();
        let next = mac.removes(&phone);
        tablet.get(&mac.send(&next, &tablet)).unwrap();
        assert_eq!(tablet.list, next);
        assert_eq!(tablet.list.main_key().unwrap().epoch(), 2);
        // The removed one is not in it, so it cannot even be locked for it.
        let refused = next.lock(&mac.keys.signing, &phone.known);
        assert_eq!(refused, Err(CannotLock::NotInList));
        let refused = next.lock(&phone.keys.signing, &tablet.known);
        assert_eq!(refused, Err(CannotLock::OtherSigner));
    }

    #[test]
    fn an_older_list_is_refused() {
        let ([mut mac, phone, _, mut vps], _) = family();
        let before_removal = mac.adds("new");
        let old = mac.send(&before_removal, &vps);
        mac.list = before_removal;
        let newest = mac.send(&mac.removes(&phone), &vps);
        vps.get(&old).unwrap();
        vps.get(&newest).unwrap();
        // The server sends the list from before the removal, and the same again.
        assert_eq!(vps.get(&old), Err(Refused::Older));
        assert_eq!(vps.get(&newest), Err(Refused::Older));
        assert_eq!(vps.list.number, 6);
    }

    #[test]
    fn a_removed_device_changes_nothing_after_the_machine_knows_it() {
        let ([mac, phone, _, mut vps], _) = family();
        // It made these while it still counted, for example on the last evening.
        let own = phone.adds("friend");
        let made_before = [renumbered(&own, 500), own].map(|list| phone.send(&list, &vps));
        vps.get(&mac.send(&mac.removes(&phone), &vps)).unwrap();
        for locked in &made_before {
            assert_eq!(vps.get(locked), Err(Refused::UnknownDevice));
        }
        // And one on top of the newest list, which the server may show it.
        let on_top = renumbered(&phone.adds("friend"), vps.list.number + 1);
        let refused = vps.get(&phone.send(&on_top, &vps));
        assert_eq!(refused, Err(Refused::UnknownDevice));
    }

    /// The lost phone and the server, before the machine knows the removal. The
    /// phone changes nothing but the number. Everything works as always, but
    /// the phone still counts. Only the confirmation shows it.
    #[test]
    fn a_removed_phone_that_stays_is_noticed() {
        for number in [5, 1003] {
            let ([mut mac, phone, _, mut vps], _) = family();
            let without_phone = mac.removes(&phone);
            let from_mac = mac.send(&without_phone, &vps);
            let own = renumbered(&phone.list, number);
            vps.get(&phone.send(&own, &vps)).unwrap();
            assert!(vps.get(&from_mac).is_err());
            mac.list = without_phone;
            assert!(vps.list.signers().contains(&phone.signer()));
            assert!(vps.list.signers().contains(&mac.signer()));

            let says = vps.list.confirm(&vps.known.id, &vps.keys.signing);
            let (id, agreement) = mac.list.check_confirmation(&says).unwrap();
            let expected = match number {
                5 => Agreement::Different,
                _ => Agreement::Ahead,
            };
            assert_eq!((&id, agreement), (&vps.known.id, expected));

            // The user logs in to the machine and pairs it again.
            let code = PairingCode::random();
            let offer = Offer {
                id: vps.known.id.clone(),
                device: vps.keys.id(),
                kind: Kind::Machine,
                name: vps.known.name.clone(),
            };
            let locked = Welcome::lock(&mac.signer(), &mac.list, &code, &offer).unwrap();
            let welcome = Welcome::open(&code, &offer, &vps.keys.lock, &locked).unwrap();
            vps.list = welcome.list;
            let says = vps.list.confirm(&vps.known.id, &vps.keys.signing);
            let agreement = mac.list.check_confirmation(&says).unwrap().1;
            assert_eq!(agreement, Agreement::Same);
            let again = renumbered(&phone.list, 1100);
            let refused = vps.get(&phone.send(&again, &vps));
            assert_eq!(refused, Err(Refused::UnknownDevice));
        }
    }

    #[test]
    fn a_confirmation_says_what_somebody_really_has() {
        let ([mut mac, phone, mut tablet, mut vps], _) = family();
        let check = |mac: &Person, who: &Person| {
            let says = who.list.confirm(&who.known.id, &who.keys.signing);
            mac.list.check_confirmation(&says).unwrap().1
        };
        assert_eq!(check(&mac, &vps), Agreement::Same);
        assert_eq!(check(&mac, &tablet), Agreement::Same);
        let next = mac.removes(&phone);
        let (for_vps, for_tablet) = (mac.send(&next, &vps), mac.send(&next, &tablet));
        mac.list = next;
        assert_eq!(check(&mac, &vps), Agreement::Behind);
        vps.get(&for_vps).unwrap();
        tablet.get(&for_tablet).unwrap();
        assert_eq!(check(&mac, &vps), Agreement::Same);
        assert_eq!(check(&mac, &tablet), Agreement::Same);
        assert_eq!(check(&phone, &vps), Agreement::Ahead);

        // Only the one itself can confirm, and nobody can change it.
        let says = vps.list.confirm(&vps.known.id, &vps.keys.signing);
        assert_eq!(says.len(), 121);
        for bad in with_a_changed_bit(&says) {
            assert!(mac.list.check_confirmation(&bad).is_err());
        }
        let made_up = mac.list.confirm(&vps.known.id, &phone.keys.signing);
        let refused = mac.list.check_confirmation(&made_up);
        assert_eq!(refused, Err(Refused::BadSignature));
        let gone = phone.list.confirm(&phone.known.id, &phone.keys.signing);
        let refused = mac.list.check_confirmation(&gone);
        assert_eq!(refused, Err(Refused::UnknownDevice));
    }

    #[test]
    fn of_two_lists_with_the_same_number_the_first_one_counts() {
        let ([mac, mut phone, _, mut vps], _) = family();
        let (from_mac, from_phone) = (mac.adds("watch"), phone.adds("laptop"));
        assert_eq!(from_mac.number, from_phone.number);
        vps.get(&mac.send(&from_mac, &vps)).unwrap();
        let refused = vps.get(&phone.send(&from_phone, &vps));
        assert_eq!(refused, Err(Refused::TwoLists));
        // The phone takes the list of the Mac, and repeats its change.
        phone.get(&mac.send(&from_mac, &phone)).unwrap();
        vps.get(&phone.send(&phone.adds("laptop"), &vps)).unwrap();
        assert_eq!((vps.list.number, vps.list.devices.len()), (6, 5));
    }

    #[test]
    fn a_machine_needs_the_list_that_brought_the_next_signer() {
        let ([mac, _, _, mut vps], _) = family();
        let (keys, new) = known("new phone");
        let five = mac.list.with(Kind::Device, new.clone(), &mac.server());
        let five = five.unwrap();
        let new_phone = Person {
            list: five.view_for(&new).unwrap(),
            keys,
            known: new,
        };
        let six = new_phone.send(&new_phone.removes(&mac), &vps);
        assert_eq!(vps.get(&six), Err(Refused::UnknownDevice));
        vps.get(&mac.send(&five, &vps)).unwrap();
        assert_eq!(vps.get(&six), Ok(new_phone.signer()));
    }

    /// Each of these is signed by a good device that has a bad program.
    #[test]
    fn a_list_that_breaks_a_rule_is_refused() {
        let ([mac, phone, _, mut vps], _) = family();
        let machine = vps.known.clone();
        let mut check = |change: &dyn Fn(&mut DeviceList)| {
            let mut list = mac.adds("watch").view_for(&machine).unwrap();
            change(&mut list);
            let refused = vps.get(&forge(&mac, &list, &vps));
            assert_eq!(refused, Err(Refused::BadList), "{list:?}");
        };
        let public = |epoch| MainPublic {
            epoch,
            receiver: MainKey::random().public().receiver,
        };
        let gone = |list: &mut DeviceList, who: &Person| {
            list.devices.retain(|known| known.id != who.known.id);
        };
        // The phone is missing, but it still knows the main key.
        check(&|list| gone(list, &phone));
        // It stays, but with another key for what is locked for it.
        check(&|list| list.devices[1].device.receiver = known("x").1.device.receiver);
        // The signer is missing, although there is a new main key.
        check(&|list| {
            gone(list, &mac);
            list.view = View::Machine(public(2));
        });
        // Another main key with the same epoch.
        check(&|list| list.view = View::Machine(public(1)));
        // More new main keys than changes, and too many changes at once.
        check(&|list| list.view = View::Machine(public(3)));
        check(&|list| list.number = 4 + 1001);
        check(&|list| list.number = u64::MAX);
        check(&|list| list.origin = Id::random());
        check(&|list| list.devices.clear());
        // The machine counts as a device.
        check(&|list| list.devices.push(machine.clone()));
        // Somebody is in it twice, with only one thing the same.
        for same in [
            |new: &mut Known, old: &Known| new.id = old.id.clone(),
            |new: &mut Known, old: &Known| new.device.signer = old.device.signer,
            |new: &mut Known, old: &Known| new.device.receiver = old.device.receiver,
        ] {
            check(&|list| {
                let mut new = known("x").1;
                same(&mut new, &list.devices[2]);
                list.devices.push(new);
            });
        }
        // The main key itself for a machine.
        let secret = forge(&mac, &mac.adds("watch"), &vps);
        assert_eq!(vps.get(&secret), Err(Refused::OtherKind));

        // The epoch goes back.
        let next = mac.removes(&phone);
        vps.get(&mac.send(&next, &vps)).unwrap();
        let mut back = mac.adds("watch").view_for(&vps.known).unwrap();
        back.devices.retain(|known| known.id != phone.known.id);
        back.number = 6;
        let refused = vps.get(&forge(&mac, &back, &vps));
        assert_eq!(refused, Err(Refused::BadList));
        // After all of that, a good list still counts.
        let good = next
            .with(Kind::Device, known("watch").1, &next.members().unwrap())
            .unwrap();
        vps.get(&mac.send(&good, &vps)).unwrap();
    }

    /// The same for a list that is for a device.
    #[test]
    fn a_list_for_a_device_that_breaks_a_rule_is_refused() {
        let ([mac, _, mut tablet, vps], _) = family();
        let own_id = tablet.known.id.clone();
        let mut check = |change: &dyn Fn(&mut DeviceList)| {
            let mut list = mac.adds("watch");
            change(&mut list);
            let refused = tablet.get(&forge(&mac, &list, &tablet));
            assert_eq!(refused, Err(Refused::BadList), "{list:?}");
        };
        let other = RecoveryKey::random().signer();
        // New words without a new main key.
        check(&|list| own(list).recovery = other);
        // The words are a device or a machine at the same time.
        check(&|list| {
            let signer = list.devices[0].device.signer;
            own(list).recovery = signer;
        });
        check(&|list| own(list).recovery = vps.signer());
        // The receiver of the list is not in it.
        check(&|list| {
            list.devices.retain(|known| known.id != own_id);
            own(list).main = own(list).main.next_after(0);
        });
        check(&|list| {
            let twice = list.devices[0].clone();
            own(list).machines.push(twice);
        });
    }

    /// Somebody else has the unlocked phone and pushes everything up as fast as
    /// they can, before the user removes it.
    #[test]
    fn a_device_can_always_be_removed() {
        let ([mut mac, phone, _, mut vps], _) = family();
        for _ in 0..200 {
            let mut next = renumbered(&mac.list, mac.list.number + 1000);
            let epoch = mac.list.main().epoch + 999;
            own(&mut next).main = own(&mut next).main.next_after(epoch);
            let (for_mac, for_vps) = (phone.send(&next, &mac), phone.send(&next, &vps));
            mac.get(&for_mac).unwrap();
            vps.get(&for_vps).unwrap();
        }
        assert_eq!(mac.list.main().epoch, 200_001);
        let next = mac.removes(&phone);
        let saved = next.to_secret_bytes();
        assert_eq!(DeviceList::from_secret_bytes(&saved).as_ref(), Ok(&next));
        vps.get(&mac.send(&next, &vps)).unwrap();
        assert!(!vps.list.signers().contains(&phone.signer()));
    }

    /// The Mac starts again and keeps its keys, so its old lists still have a
    /// good signature and a higher number.
    #[test]
    fn a_list_from_before_a_new_start_never_counts_again() {
        let ([mac, _, _, mut vps], words) = family();
        let old = mac.send(&mac.adds("friend"), &vps);
        let again = DeviceList::first(mac.known.clone(), &words);
        let again = again
            .with(Kind::Machine, vps.known.clone(), &again.members().unwrap())
            .unwrap();
        vps.list = again.view_for(&vps.known).unwrap();
        assert_eq!(vps.get(&old), Err(Refused::BadList));
        assert_eq!(vps.list.signers(), [mac.signer()]);
    }

    #[test]
    fn a_list_is_only_for_its_receiver() {
        let ([mac, _, mut tablet, mut vps], _) = family();
        let for_tablet = mac.send(&mac.adds("watch"), &tablet);
        assert_eq!(vps.get(&for_tablet), Err(Refused::CannotOpen));
        // The tablet opens it and locks it again for the machine.
        let letter = tablet.keys.lock.open(LIST, &for_tablet).unwrap();
        let receiver = vps.known.device.receiver;
        let passed_on = receiver.lock(LIST, &letter).unwrap();
        assert_eq!(vps.get(&passed_on), Err(Refused::BadSignature));
        tablet.get(&for_tablet).unwrap();
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let ([mac, _, _, vps], _) = family();
        for bad in with_a_changed_bit(&mac.send(&mac.adds("watch"), &vps)) {
            assert!(vps.list.open_next(&vps.keys, &bad).is_err());
        }
    }

    #[test]
    fn nobody_is_added_twice_and_the_last_device_stays() {
        let ([mac, phone, _, vps], words) = family();
        let add = |kind, known: &Known| mac.list.with(kind, known.clone(), &mac.server());
        for (kind, known) in [
            (Kind::Device, &phone.known),
            (Kind::Machine, &phone.known),
            (Kind::Device, &vps.known),
        ] {
            assert_eq!(add(kind, known), Err(CannotLock::AlreadyKnown));
        }
        // One thing that is the same is enough.
        let new = known("new").1;
        for change in [
            |new: &mut Known, old: &Known| new.id = old.id.clone(),
            |new: &mut Known, old: &Known| new.device.signer = old.device.signer,
            |new: &mut Known, old: &Known| new.device.receiver = old.device.receiver,
        ] {
            let mut new = new.clone();
            change(&mut new, &phone.known);
            assert_eq!(add(Kind::Device, &new), Err(CannotLock::AlreadyKnown));
        }
        assert!(add(Kind::Device, &new).is_ok());

        let alone = DeviceList::first(mac.known.clone(), &words);
        let server = alone.members().unwrap();
        let refused = alone.without(&mac.signer(), &server);
        assert_eq!(refused, Err(CannotLock::LastDevice));
        let refused = alone.without(&phone.signer(), &server);
        assert_eq!(refused, Err(CannotLock::NotInList));
        // Only devices change the list.
        let refused = vps.list.with(Kind::Device, new, &mac.server());
        assert_eq!(refused, Err(CannotLock::OtherKind));
        assert_eq!(vps.list.members(), Err(CannotLock::OtherKind));
    }

    #[test]
    fn the_history_of_a_removed_machine_can_still_be_read() {
        let ([mac, _, _, vps], _) = family();
        let main = mac.list.main_key().unwrap();
        let session = Id::random();
        let key = SessionKey::random(&main.public());
        let (id, signing) = (&vps.known.id, &vps.keys.signing);
        let envelope = SessionEnvelope::lock(&key, &session, id, signing).unwrap();
        let next = mac.removes(&vps);
        // A machine never knew the main key, so it stays.
        assert_eq!(next.main(), mac.list.main());
        assert!(next.machines().is_empty());
        assert_eq!(next.former()[0].name, vps.known.name);
        // A device that comes later, or that comes back with the words.
        let copy = next.copy_for_recovery().unwrap();
        let read = DeviceList::recover(main, &copy).unwrap();
        let signer = read.signer_of(id).unwrap();
        assert_eq!(envelope.open(main, id, &signer), Ok(key));
        assert_eq!(read.signer_of(&Id::random()), None);
        // It is only for reading: no commands, and no way back as a device.
        assert!(!read.signers().contains(&signer));
        let refused = next.with(Kind::Device, vps.known, &next.members().unwrap());
        assert_eq!(refused, Err(CannotLock::AlreadyKnown));
    }

    /// Whoever has the old keys of the machine can no longer write in it.
    #[test]
    fn a_machine_can_get_new_keys() {
        let ([mac, _, _, vps], _) = family();
        let removed = mac.removes(&vps);
        let new = Known {
            device: DeviceKeys::random().id(),
            ..vps.known.clone()
        };
        let add = |known: &Known| {
            let server = removed.members().unwrap();
            removed.with(Kind::Machine, known.clone(), &server).unwrap()
        };
        let next = add(&new);
        assert_eq!(next.signer_of(&new.id), Some(new.device.signer));
        // Removed once more: the newest keys are the ones that count.
        let last = next.without(&new.device.signer, &next.members().unwrap());
        let last = last.unwrap();
        assert_eq!(last.signer_of(&new.id), Some(new.device.signer));
        assert_eq!(last.former().len(), 1);
        // The same machine with its old keys can come back too.
        let back = add(&vps.known);
        assert_eq!(back.signer_of(&vps.known.id), Some(vps.signer()));
    }

    #[test]
    fn a_removal_works_even_with_many_former_machines() {
        let ([mac, _, _, vps], _) = family();
        let mut list = mac.list;
        let old = |number: u8| Former {
            id: Id::random(),
            signer: SigningKey::from_secret_bytes(&[number; 32]).signer(),
            name: Name::new("old").unwrap(),
        };
        own(&mut list).former = (0..MOST_KNOWN as u8).map(old).collect();
        let first = list.former()[0].clone();
        let next = list.without(&vps.signer(), &list.members().unwrap());
        let next = next.unwrap();
        assert_eq!(next.former().len(), MOST_KNOWN);
        assert!(!next.former().contains(&first));
        assert_eq!(next.signer_of(&vps.known.id), Some(vps.signer()));
        let saved = next.to_secret_bytes();
        assert_eq!(DeviceList::from_secret_bytes(&saved), Ok(next));
    }

    /// The Mac removes the phone, and is lost before anybody else could get the
    /// list. Only the machine has it.
    #[test]
    fn another_device_goes_on_after_a_half_change() {
        let ([mac, phone, mut tablet, mut vps], _) = family();
        let half = mac.removes(&phone);
        vps.get(&mac.send(&half, &vps)).unwrap();
        let signed = half.members().unwrap().sign(&mac.keys.signing).unwrap();

        let server = tablet.list.check_members(&signed).unwrap();
        let refused = tablet.list.without(&phone.signer(), &server);
        assert_eq!(refused, Err(CannotLock::OldList));
        let next = tablet.list.go_on(&server, &tablet.keys.signing).unwrap();
        assert_eq!((next.number, next.main().epoch), (6, 3));
        assert!(!next.signers().contains(&phone.signer()));
        // Those who have the half change take it, and the others too.
        let ([.., mut other], _) = family();
        other.known = vps.known.clone();
        other.list = tablet.list.view_for(&vps.known).unwrap();
        other.keys = DeviceKeys::from_secret_bytes(&vps.keys.to_secret_bytes()).unwrap();
        for machine in [&mut vps, &mut other] {
            machine.get(&tablet.send(&next, machine)).unwrap();
        }
        assert_eq!(vps.list, other.list);
        // The server takes it as well, with everything in it.
        let change = Change::new(&tablet.list, &next, &server, &tablet.keys.signing, None);
        let change = change.unwrap().to_bytes();
        let (_, members) = Change::open_next(&server, &change).unwrap();
        assert_eq!(members, next.members().unwrap());
        tablet.list = next;

        // Without a half change, there is nothing to go on with.
        let refused = tablet.list.go_on(&tablet.server(), &tablet.keys.signing);
        assert_eq!(refused, Err(CannotLock::NotNeeded));
        // A device that was removed by the half change cannot do this.
        let refused = phone.list.go_on(&server, &phone.keys.signing);
        assert_eq!(refused, Err(CannotLock::NotInList));
    }

    /// After the half change, somebody also came in with the 24 words. The tablet
    /// opens both members, one after the other.
    #[test]
    fn another_device_goes_on_when_the_words_were_used_too() {
        let ([mac, phone, tablet, mut vps], words) = family();
        let half = mac.removes(&phone);
        vps.get(&mac.send(&half, &vps)).unwrap();
        let signed = half.members().unwrap().sign(&mac.keys.signing).unwrap();
        let first = tablet.list.check_members(&signed).unwrap();
        let new = known("new phone").1.member();
        let let_in = first.with_words(&words, new).unwrap();
        // Alone, they do not fit to the list of the tablet.
        let refused = tablet.list.check_members(&let_in);
        assert_eq!(refused, Err(Refused::BadList));
        let newest = first.open_next(&let_in).unwrap();
        assert_eq!((newest.number(), newest.list()), (6, 5));

        let signing = &tablet.keys.signing;
        let next = tablet.list.go_on(&newest, signing).unwrap();
        assert_eq!(next.number, 7);
        let change = Change::new(&tablet.list, &next, &newest, signing, None).unwrap();
        assert!(Change::open_next(&newest, &change.to_bytes()).is_ok());
        vps.get(change.list_for(&vps.known.id).unwrap()).unwrap();
        assert!(!vps.list.signers().contains(&phone.signer()));
    }

    #[test]
    fn a_device_that_comes_back_with_the_words_can_start_again() {
        let ([mac, _, _, mut vps], words) = family();
        let main = mac.list.main_key().unwrap();
        let copy = mac.list.copy_for_recovery().unwrap();
        let old = DeviceList::recover(main, &copy).unwrap();
        let (keys, this) = known("new phone");
        let server = mac.server();
        let refused = old.start_again(this.clone(), &RecoveryKey::random(), &server);
        assert_eq!(refused, Err(CannotLock::OtherWords));
        let refused = old.start_again(mac.known.clone(), &words, &server);
        assert_eq!(refused, Err(CannotLock::AlreadyKnown));

        let list = old.start_again(this.clone(), &words, &server).unwrap();
        assert_eq!(list.devices(), std::slice::from_ref(&this));
        assert!(list.machines().is_empty());
        assert_eq!(list.signer_of(&vps.known.id), Some(vps.signer()));
        // It is a stranger for the machine, until the user pairs that again.
        let list = list
            .with(Kind::Machine, vps.known.clone(), &list.members().unwrap())
            .unwrap();
        let locked = list.lock(&keys.signing, &vps.known).unwrap();
        assert_eq!(vps.get(&locked), Err(Refused::UnknownDevice));
        // The new main key opens the one before it, and so the whole history.
        let older = list.main_key().unwrap().lock_older(main).unwrap();
        let read = list.main_key().unwrap().open_older(&older);
        assert_eq!(read.as_ref(), Ok(main));
    }

    /// All devices are lost, and the new phone pairs the machine. Both main keys
    /// have epoch 1.
    #[test]
    fn after_a_new_start_nothing_has_the_same_name_as_before() {
        let (_, vps) = known("vps");
        let signing = SigningKey::random();
        let session = Id::random();
        let lock = |main: &MainKey| {
            let key = SessionKey::random(&main.public());
            let envelope = SessionEnvelope::lock(&key, &session, &vps.id, &signing).unwrap();
            let place = Context {
                session: session.clone(),
                number: 1,
                kind: Content::Entry,
            };
            let entry = SealedEntry::lock(&place, b"hello", &key, &main.public(), &signing);
            (envelope, entry.unwrap())
        };
        let (old, new) = (MainKey::random(), MainKey::random());
        assert_eq!(old.epoch(), new.epoch());
        let (before, again) = (lock(&old), lock(&new));
        assert_ne!(before.0.main, again.0.main);
        assert_ne!(before.0.key, again.0.key);
        assert_ne!(before.1.key, again.1.key);
        // So a server that keeps both finds the right one for the new phone.
        let envelopes = [&before.0, &again.0];
        let name = new.public().name();
        let envelope = envelopes.iter().find(|envelope| envelope.main == name);
        let key = envelope.unwrap().open(&new, &vps.id, &signing.signer());
        let key = key.unwrap();
        let entries = [&before.1, &again.1];
        let entry = entries.iter().find(|entry| entry.key == key.name());
        let read = entry
            .unwrap()
            .open_entry(&key, &signing.signer(), &session, 1);
        assert_eq!(read, Ok(b"hello".to_vec()));
    }

    #[test]
    fn a_saved_list_can_always_be_read_back() {
        let ([mac, _, _, vps], words) = family();
        let long = "Рабочий ноутбук Александры Константиновны Преображенской";
        let named = |name: &str| DeviceList::first(known(name).1, &words);
        let lists = [mac.list, vps.list, named(long), named(&"😀".repeat(100))];
        for list in &lists {
            let saved = list.to_secret_bytes();
            assert_eq!(DeviceList::from_secret_bytes(&saved).as_ref(), Ok(list));
            let longer = [&saved[..], &[0]].concat();
            let shorter = &saved[..saved.len() - 1];
            for bad in [&longer[..], shorter, &[]] {
                assert!(DeviceList::from_secret_bytes(bad).is_err());
            }
        }
    }

    /// Nobody could change such a list again, and no command would count.
    #[test]
    fn a_saved_list_without_any_device_is_refused() {
        let ([mac, _, _, vps], _) = family();
        for mut list in [mac.list, vps.list] {
            list.devices.clear();
            let refused = DeviceList::from_secret_bytes(&list.to_secret_bytes());
            assert_eq!(refused, Err(Refused::BadList));
        }
    }

    #[test]
    fn a_full_list_fits_and_a_longer_one_does_not() {
        let ([mac, phone, ..], _) = family();
        let name = "😀".repeat(100);
        let mut list = mac.adds("watch");
        own(&mut list).machines = (0..MOST_KNOWN).map(|_| known(&name).1).collect();
        let locked = mac.send(&list, &phone);
        let (read, _) = phone.list.open_next(&phone.keys, &locked).unwrap();
        assert_eq!(read, list);
        let new = known("one more").1;
        let refused = list.with(Kind::Machine, new.clone(), &list.members().unwrap());
        assert_eq!(refused, Err(CannotLock::TooLarge));
        assert!(
            list.with(Kind::Device, new.clone(), &list.members().unwrap())
                .is_ok()
        );
        // From a bad program.
        own(&mut list).machines.push(new);
        let locked = forge(&mac, &list, &phone);
        let refused = phone.list.open_next(&phone.keys, &locked);
        assert_eq!(refused, Err(Refused::NotReadable));
    }
}
