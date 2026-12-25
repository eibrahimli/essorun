//! An installed chain and the private data a device knows.
//!
//! The signed chain decides membership and the allowed main keys. The copy
//! can fill in missing names and keys. It cannot change a name or erase a key.
//!
//! | Object | Fields and byte counts |
//! | --- | --- |
//! | Device or words letter | sealed box for the main key (epoch 8, key 32) |
//! | Private copy | shared lock with the main key, bound to the origin and number |
//! | Private content | names (count 4, then signer 32, length 2 and text), keys (count 4, then 40 per key) |
//! | Local list | version (1), chain, private mark (1), then private content and ready mark (1) for a device |
//! | Confirmation | version (1), signature (64), id (16), number (8), head name (32) |

use std::{collections::{HashMap, HashSet}, sync::Arc};

use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    id::Id,
    keys::{DeviceId, DeviceKeys, KeyName, LockKey, MainKey, MainPublic, Receiver, Signer, SigningKey},
    lock::{derive, lock_shared, open_shared},
    members::{Archive, Chain, Change, CheckedMembers, Member, Members, MembersName, Roster, ServerView,
        read_many, read_signer, write_many},
    name::Name,
    recovery::RecoveryKey,
    sign::{Label, Signature},
};

const COPY: Label = Label::new("essorun/list-copy/2");
const MAIN: Label = Label::new("essorun/main-letter/2");
const CONFIRMED: Label = Label::new("essorun/list-confirmed/2");
const SHARED_HISTORY: usize = 2_000;
pub(crate) const KNOWN: usize = ID + 64 + 2 + 4 * Name::MOST_LETTERS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind { Machine = 1, Device = 2 }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub id: Id,
    pub device: DeviceId,
    pub name: Name,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceList {
    chain: Option<Chain>,
    private: Option<Private>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Private {
    names: HashMap<Signer, Name>,
    keys: HashMap<KeyName, Arc<MainKey>>,
    ready: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement { Same, Behind, Ahead, Different }

#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct ListChanges {
    pub by: Signer,
    pub added: Vec<Known>,
    pub removed: Vec<Known>,
    pub new_main: bool,
    pub new_words: bool,
    pub bad_part_by: Option<Signer>,
}

#[derive(Debug)]
pub enum Edit<'a> {
    Add(Kind, Known),
    Remove { signers: &'a [Signer], words: Option<&'a RecoveryKey> },
    Rotate,
    Words(&'a RecoveryKey),
    Refresh,
}

impl DeviceList {
    pub fn members(&self) -> &Members { self.chain().head() }
    pub fn number(&self) -> u64 { self.members().number() }
    pub fn main(&self) -> MainPublic { self.members().main() }

    fn chain(&self) -> &Chain { self.chain.as_ref().expect("an installed list has a chain") }

    pub(crate) fn set_chain(&mut self, chain: Chain) { self.chain = Some(chain); }

    pub(crate) fn kind(&self) -> Kind {
        if self.private.is_some() { Kind::Device } else { Kind::Machine }
    }

    pub fn for_machine(&self) -> Self {
        Self { chain: self.chain.clone(), private: None }
    }

    pub fn main_key(&self) -> Result<&MainKey, CannotLock> {
        let own = self.private.as_ref().ok_or(CannotLock::OtherKind)?;
        if !own.ready { return Err(CannotLock::OtherKey); }
        self.key_for(self.main().name()).ok_or(CannotLock::OtherKey)
    }

    pub fn main_for(&self, name: KeyName) -> Option<&MainKey> { self.key_for(name) }

    pub(crate) fn key_for(&self, name: KeyName) -> Option<&MainKey> {
        self.private.as_ref()?.keys.get(&name).map(Arc::as_ref)
    }

    pub fn signers(&self) -> Vec<Signer> {
        self.members().devices().iter().map(|m| m.keys.signer).collect()
    }

    pub fn added_by(&self, signer: Signer) -> impl Iterator<Item = &Member> {
        self.members().roster.everybody().filter(move |m| m.added_by == signer && m.keys.signer != signer)
    }

    pub fn name_of(&self, member: &Member) -> Name { self.known(member).name }

    fn known(&self, member: &Member) -> Known {
        let name = self.private.as_ref().and_then(|own| own.names.get(&member.keys.signer))
            .cloned().unwrap_or_else(|| Name::new(member.id.short()).expect("an id starts with a letter or digit"));
        Known { id: member.id.clone(), device: member.keys, name }
    }

    pub fn present_signer(&self, machine: &Id) -> Option<Signer> {
        self.members().machines().iter().find(|m| m.id == *machine).map(|m| m.keys.signer)
    }

    pub fn history_signers<'a>(&'a self, machine: &'a Id) -> impl Iterator<Item = Signer> + 'a {
        self.chain().archive.machines.iter().filter(move |(id, _)| id == machine)
            .map(|(_, signer)| *signer).chain(self.present_signer(machine))
    }

    pub(crate) fn knows(&self, name: MembersName) -> bool { self.chain().knows(name) }

    pub(crate) fn start(previous: Option<&Self>, this: Known, by: &SigningKey, words: &RecoveryKey) -> Result<Change, CannotLock> {
        if this.device.signer != by.signer() { return Err(CannotLock::OtherSigner); }
        let (mut private, archive, epoch) = if let Some(old) = previous {
            let private = old.private.clone().ok_or(CannotLock::OtherKind)?;
            let mut archive = old.chain().archive.clone();
            archive.keys.push(old.main());
            archive.machines.extend(old.members().machines().iter().map(|m| (m.id.clone(), m.keys.signer)));
            (private, archive, old.main().epoch)
        } else {
            (Private::default(), Archive::default(), 0)
        };
        let main = private.rotate(epoch);
        let member = Member::new(&this, by.signer());
        private.names.insert(this.device.signer, this.name);
        let roster = Roster {
            origin: Id::random(), before: MembersName::FIRST, number: 1, main,
            words: words.public(), words_by: by.signer(), devices: vec![member],
            machines: Vec::new(), archive,
        };
        Change::build(None, roster, Self { chain: None, private: Some(private) }, by)
    }

    /// Use the history on this device. The user authorizes the new chain on
    /// the server's machine, even if a later head removed this device.
    pub fn start_again(&self, this: Known, by: &SigningKey, words: &RecoveryKey) -> Result<Change, CannotLock> {
        Self::start(Some(self), this, by, words)
    }

    pub(crate) fn edit(&self, by: &SigningKey, edit: Edit<'_>) -> Result<Change, CannotLock> {
        let mut private = self.private.clone().ok_or(CannotLock::OtherKind)?;
        let head = self.members();
        let signer = by.signer();
        if head.device(signer).is_none() { return Err(CannotLock::OtherSigner); }
        let mut roster = head.roster.clone();
        roster.archive = Archive::default();
        roster.before = head.name();
        roster.number = roster.number.checked_add(1).ok_or(CannotLock::TooLarge)?;
        let mut rotate = !private.ready;
        let words = match edit {
            Edit::Add(kind, known) => {
                if roster.everybody().any(|m| m.id == known.id || m.keys.signer == known.device.signer
                    || m.keys.receiver == known.device.receiver) {
                    return Err(CannotLock::AlreadyKnown);
                }
                let member = Member::new(&known, signer);
                match kind {
                    Kind::Device => roster.devices.push(member),
                    Kind::Machine => roster.machines.push(member),
                }
                private.names.insert(known.device.signer, known.name);
                None
            }
            Edit::Remove { signers, words } => {
                if signers.contains(&signer) { return Err(CannotLock::OtherSigner); }
                if signers.is_empty() || signers.iter().any(|gone| roster.everybody().all(|m| m.keys.signer != *gone)) {
                    return Err(CannotLock::NotInList);
                }
                if words.is_none() && signers.contains(&roster.words_by) { return Err(CannotLock::WordsNeeded); }
                roster.devices.retain(|m| !signers.contains(&m.keys.signer));
                roster.machines.retain(|m| !signers.contains(&m.keys.signer));
                rotate |= roster.devices.len() != head.devices().len();
                words
            }
            Edit::Rotate => { rotate = true; None }
            Edit::Words(words) => Some(words),
            Edit::Refresh => None,
        };
        if let Some(words) = words {
            let public = words.public();
            if public == roster.words { return Err(CannotLock::OtherWords); }
            roster.words = public;
            roster.words_by = signer;
            rotate = true;
        }
        if rotate { roster.main = private.rotate(roster.main.epoch); }
        Change::build(Some(self.chain().clone()), roster, Self { chain: self.chain.clone(), private: Some(private) }, by)
    }

    pub fn check_members(&self, view: ServerView<'_>) -> Result<CheckedMembers, Refused> {
        CheckedMembers::check(self.chain().clone(), view)
    }

    /// Save this result even if the private part failed. Its signed head is
    /// still usable. Ask for the same parts again or make a fresh main key.
    pub fn follow(&self, keys: &DeviceKeys, checked: &CheckedMembers, letter: Option<&[u8]>, copy: Option<&[u8]>) -> Result<(Self, Vec<ListChanges>), Refused> {
        if checked.from != self.members().name() { return Err(Refused::OtherMembers); }
        let head = checked.chain.head();
        let own = keys.id();
        if !head.roster.people(self.kind()).iter().any(|m| m.keys == own) { return Err(Refused::Removed); }
        let mut next = Self { chain: Some(checked.chain.clone()), private: self.private.clone() };
        let mut bad = None;
        if let Some(private) = &mut next.private
            && (head.name() != checked.from || letter.is_some() || copy.is_some()) {
            private.ready = false;
            let load = || {
                let letter = letter.filter(|part| head.letter_fits(own.signer, part)).ok_or(Refused::BadChange)?;
                let copy = copy.filter(|part| head.copy_fits(part)).ok_or(Refused::BadChange)?;
                let main = open_main(&keys.lock, head.main(), letter)?;
                Private::open_copy(&checked.chain, main, copy)
            };
            match load() {
                Ok(incoming) => private.merge(incoming),
                Err(_) => bad = Some(head.signer()),
            }
        }
        let start = self.chain().links.len() - 1;
        let reports = checked.chain.links[start..].windows(2).map(|pair| {
            let (old, new) = (&pair[0], &pair[1]);
            let differences = |before: &Members, after: &Members| {
                [Kind::Device, Kind::Machine].into_iter().flat_map(|kind| {
                    after.roster.people(kind).iter().filter(move |m| !before.roster.people(kind).contains(m))
                }).map(|m| next.known(m)).collect()
            };
            ListChanges {
                by: new.signer(), added: differences(old, new), removed: differences(new, old),
                new_main: old.main() != new.main(), new_words: old.roster.words != new.roster.words,
                bad_part_by: (new.name() == head.name()).then_some(bad).flatten(),
            }
        }).collect::<Vec<_>>();
        let mut reports = reports;
        if reports.is_empty() && bad.is_some() {
            reports.push(ListChanges { by: head.signer(), added: Vec::new(), removed: Vec::new(),
                new_main: false, new_words: false, bad_part_by: bad });
        }
        Ok((next, reports))
    }

    pub(crate) fn lock_copy(&self, main: &MainKey, roster: &Roster) -> Result<Vec<u8>, CannotLock> {
        let private = self.private.as_ref().ok_or(CannotLock::OtherKind)?;
        let mut names: Vec<_> = roster.everybody().filter_map(|m| private.names.get_key_value(&m.keys.signer)).collect();
        let archive = self.chain.as_ref().map_or(&roster.archive, |chain| &chain.archive);
        names.extend(archive.machines.iter().rev().filter_map(|(_, signer)| private.names.get_key_value(signer)).take(SHARED_HISTORY));
        // A removed machine can be in the source roster before the next link
        // places it in the archive.
        if let Some(chain) = &self.chain {
            names.extend(chain.head().machines().iter().filter(|m| !roster.machines.contains(m))
                .filter_map(|m| private.names.get_key_value(&m.keys.signer)));
        }
        let main_name = roster.main.name();
        let mut keys: Vec<_> = private.keys.iter().filter(|(name, _)| **name != main_name).collect();
        keys.sort_unstable_by_key(|(name, _)| std::cmp::Reverse(name.epoch()));
        keys.truncate(SHARED_HISTORY);
        let plain = Private::write(names, keys);
        lock_shared(&derive(main.lock().to_secret_bytes().as_slice(), COPY), &copy_place(roster), &plain)
    }

    pub(crate) fn recover(chain: Chain, main: MainKey, copy: &[u8]) -> Result<Self, Refused> {
        let private = Private::open_copy(&chain, main, copy)?;
        Ok(Self { chain: Some(chain), private: Some(private) })
    }

    pub fn confirm(&self, own: &Id, signing: &SigningKey) -> Vec<u8> {
        let content = Writer::with_space(ID + 40).id(own)
            .add(&self.number().to_be_bytes()).add(&self.members().name().to_bytes()).finish_public();
        Writer::with_space(65 + content.len()).add(&[VERSION])
            .add(&signing.sign(CONFIRMED, &content).to_bytes()).add(&content).finish_public()
    }

    pub fn check_confirmation(&self, bytes: &[u8]) -> Result<(Id, Agreement), Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let signature = Signature::from_bytes(reader.array()?);
        let content = reader.rest();
        let mut reader = Reader::new(content);
        let id = reader.id()?;
        let number = u64::from_be_bytes(reader.array()?);
        let name = MembersName::read(&mut reader)?;
        reader.end()?;
        let who = self.members().roster.everybody().find(|m| m.id == id).ok_or(Refused::UnknownDevice)?;
        who.keys.signer.check(CONFIRMED, content, &signature)?;
        let agreement = if name == self.members().name() && number == self.number() { Agreement::Same }
            else if name != self.members().name() && self.knows(name) { Agreement::Behind }
            else if number > self.number() { Agreement::Ahead } else { Agreement::Different };
        Ok((id, agreement))
    }

    /// Save the chain and all local history together.
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        let out = self.chain().write(Writer::with_space(0).add(&[VERSION]), true);
        match &self.private {
            None => out.add(&[0]).finish(),
            Some(own) => {
                let mut names: Vec<_> = own.names.iter().collect();
                names.sort_unstable_by_key(|(signer, _)| signer.to_bytes());
                let mut keys: Vec<_> = own.keys.iter().collect();
                keys.sort_unstable_by_key(|(name, _)| name.to_bytes());
                let private = Private::write(names, keys);
                out.add(&[1, u8::from(own.ready)]).add(&private).finish()
            }
        }
    }

    pub fn from_own_database(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let chain = Chain::read(&mut reader, None)?;
        let private = match reader.array()? {
            [0] => None,
            [1] => {
                let ready = match reader.array()? {
                    [0] => false, [1] => true, _ => return Err(Refused::NotReadable),
                };
                let mut private = Private::read(&mut reader)?;
                if ready && !private.keys.contains_key(&chain.head().main().name()) {
                    return Err(Refused::BadList);
                }
                private.ready = ready;
                Some(private)
            }
            _ => return Err(Refused::NotReadable),
        };
        reader.end()?;
        Ok(Self { chain: Some(chain), private })
    }
}

impl Private {
    fn rotate(&mut self, epoch: u64) -> MainPublic {
        let key = MainKey::after(epoch);
        let public = key.public();
        self.keys.insert(public.name(), Arc::new(key));
        self.ready = true;
        public
    }

    fn merge(&mut self, more: Self) {
        for (signer, name) in more.names { self.names.entry(signer).or_insert(name); }
        for (name, key) in more.keys { self.keys.entry(name).or_insert(key); }
        self.ready = more.ready;
    }

    fn write(names: Vec<(&Signer, &Name)>, keys: Vec<(&KeyName, &Arc<MainKey>)>) -> Zeroizing<Vec<u8>> {
        let space = 8 + names.iter().map(|(_, name)| 34 + name.as_str().len()).sum::<usize>() + keys.len() * MainKey::LENGTH;
        let out = write_many(Writer::with_space(space), &names, |out, (signer, name)| out.add(&signer.to_bytes()).name(name));
        write_many(out, &keys, |out, (_, key)| key.write(out)).finish()
    }

    fn read(input: &mut Reader<'_>) -> Result<Self, Refused> {
        let names = read_many(input, 35, |input| Ok((read_signer(input)?, input.name()?)))?;
        let keys = read_many(input, MainKey::LENGTH, MainKey::read)?;
        Ok(Self {
            names: names.into_iter().collect(),
            keys: keys.into_iter().map(|key| (key.public().name(), Arc::new(key))).collect(),
            ready: false,
        })
    }

    fn open_copy(chain: &Chain, main: MainKey, bytes: &[u8]) -> Result<Self, Refused> {
        let head = chain.head();
        let plain = open_shared(&derive(main.lock().to_secret_bytes().as_slice(), COPY), &copy_place(&head.roster), bytes)?;
        let mut input = Reader::new(&plain);
        let mut copy = Self::read(&mut input)?;
        input.end()?;
        let allowed_keys: HashSet<_> = chain.archive.keys.iter().map(MainPublic::name).collect();
        copy.keys.retain(|name, _| allowed_keys.contains(name));
        let allowed_names: HashSet<_> = head.roster.everybody().map(|m| m.keys.signer)
            .chain(chain.archive.machines.iter().map(|(_, signer)| *signer)).collect();
        copy.names.retain(|signer, _| allowed_names.contains(signer));
        copy.keys.insert(head.main().name(), Arc::new(main));
        copy.ready = true;
        Ok(copy)
    }
}

fn copy_place(roster: &Roster) -> Vec<u8> {
    Writer::with_space(ID + 8).id(&roster.origin).add(&roster.number.to_be_bytes()).finish_public()
}

pub(crate) fn seal_main(main: &MainKey, receiver: Receiver) -> Result<Vec<u8>, CannotLock> {
    receiver.lock(MAIN, &main.write(Writer::with_space(MainKey::LENGTH)).finish())
}

pub(crate) fn open_main(lock: &LockKey, expected: MainPublic, locked: &[u8]) -> Result<MainKey, Refused> {
    let plain = lock.open(MAIN, locked)?;
    let mut reader = Reader::new(&plain);
    let main = MainKey::read(&mut reader)?;
    reader.end()?;
    (main.public() == expected).then_some(main).ok_or(Refused::OtherKey)
}

pub(crate) fn read_kind(reader: &mut Reader<'_>) -> Result<Kind, Refused> {
    match reader.array()? {
        [1] => Ok(Kind::Machine), [2] => Ok(Kind::Device), _ => Err(Refused::NotReadable),
    }
}
