//! The signed chain: who belongs to the user, and what the server keeps.
//!
//! Every change of the list of devices is one link. A link names the link
//! before it, and a device of that link signs it. So nobody can leave a link
//! out, change it or put it somewhere else, and somebody who was removed can
//! never sign the next one. Everybody has all links from the first one on, and
//! checks each new one with the same rules (`Chain::append`). So two honest
//! devices never decide differently.
//!
//! **Only the chain says who belongs to the user.** The private copy fills in
//! what the chain names already: the names of members, and older main keys.
//!
//! What no rule here can prevent: a device in the wrong hands can remove all
//! others or set new words, before the user acts. The way out is a new start
//! ([`ServerState::start`]), which the user allows on the machine of the
//! server. It can be made with any good device, also with one that was removed,
//! or with the 24 words. It carries over the older main keys and the signers of
//! the machines. Nothing is lost that this device or the words could open.
//!
//! A link:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 32 | the device that signed it |
//! | 64 | its signature, over everything that follows |
//! | 64 | new words: a signature made with them, over everything that follows. Otherwise zeros |
//! | 32 | name of the link before. Zeros in the first link |
//! | 8 | number, 1 for the first link |
//! | 8 + 32 | public main key: epoch and receiver |
//! | 32 + 32 + 32 | the 24 words: signer, receiver, and the device that set them |
//! | 2 + 144 each | the devices |
//! | 2 + 144 each | the machines |
//! | 32 | hash of the private copy |
//! | 32 | hash of the letter for the words |
//! | 32 each | hashes of the letters, one for each device in the same order |
//! | 4 + 24 each | only in the first link: names of older main keys |
//! | 4 + 145 each | only in the first link: former members, with their [`Kind`] in front |
//!
//! | Member, bytes | Field |
//! | --- | --- |
//! | 16 | id |
//! | 32 + 32 | signer and receiver |
//! | 32 | the device that added it |
//! | 32 | hash of its name, see [`crate::devices`] |
//!
//! The name of a link is the SHA-256 of a label and all its bytes. A
//! [`Change`] is version (1), link, copy, letter for the words, and the letters,
//! each with its length (4) in front. A saved [`ServerState`] is version (1),
//! the links before the newest one (count (4), and each with its length (4)),
//! the newest change and the [`LetIn`] or nothing, each with its length (4).

use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::Arc,
};

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    devices::{DeviceList, Kind, open_main},
    id::Id,
    keys::{DeviceId, KeyName, MainKey, MainPublic, Receiver, Signer, SigningKey},
    lock::hash,
    recovery::{OldList, RecoveryKey},
    sign::{Label, Signature},
};

const LINK: Label = Label::new("essorun/members/1");
const NEW_WORDS: Label = Label::new("essorun/new-words/1");
const NAME: Label = Label::new("essorun/members-name/1");
const PART: Label = Label::new("essorun/change-part/1");
const LET_IN: Label = Label::new("essorun/let-in/1");
pub(crate) const LETTER: Label = Label::new("essorun/main-letter/1");

/// So many devices, and so many machines.
pub(crate) const MOST_MEMBERS: usize = 100;
/// The copy and the first link hold this many of the oldest and of the newest
/// older main keys, and the same for former members. More are left out in the
/// middle. A bad device can make thousands, but it cannot push the real ones out.
pub(crate) const SHARED: usize = 1_000;
/// With all limits above, a whole change stays below this.
const MOST_CHANGE: usize = 4 * 1024 * 1024;

/// The name of one link. It also stands for all links before it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct MembersName([u8; 32]);

impl MembersName {
    /// What the first link names as the link before it.
    pub(crate) const FIRST: Self = Self([0; 32]);

    fn of(link: &[u8]) -> Self {
        Self(hash(NAME, link))
    }

    pub fn to_bytes(self) -> [u8; 32] {
        self.0
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        reader.array().map(Self)
    }
}

impl fmt::Debug for MembersName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MembersName({})",
            *crate::bytes::to_letters(&self.0[..10])
        )
    }
}

/// A device or a machine. All of it stays the same as long as it is a member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: Id,
    pub device: DeviceId,
    pub added_by: Signer,
    /// The private copy has the name for it.
    pub(crate) name: [u8; 32],
}

impl Member {
    const LENGTH: usize = ID + 128;

    fn write(&self, out: Writer) -> Writer {
        write_device(out.id(&self.id), &self.device)
            .add(&self.added_by.to_bytes())
            .add(&self.name)
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self {
            id: reader.id()?,
            device: read_device(reader)?,
            added_by: read_signer(reader)?,
            name: reader.array()?,
        })
    }
}

/// What somebody may do on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role<'a> {
    Device(&'a Id),
    Machine(&'a Id),
    /// See [`LetIn`]. This one may only read.
    LetIn(&'a Id),
    /// Somebody who has the 24 words. This one may only read, and let in.
    Words,
}

/// What the chain knows about everything that is no longer there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Past {
    /// The main keys before the present one, oldest first.
    pub keys: Vec<KeyName>,
    /// In the order in which they left.
    pub former: Vec<(Kind, Member)>,
}

impl Past {
    pub fn step(&mut self, old: &Roster, new: &Roster) {
        if old.main != new.main {
            self.keys.push(old.main.name());
        }
        for kind in Kind::BOTH {
            let gone = old.of(kind).iter().filter(|m| !new.of(kind).contains(m));
            self.former.extend(gone.map(|m| (kind, m.clone())));
        }
    }

    /// The part that fits into a copy and a first link.
    pub fn shared(&self) -> Self {
        Self {
            keys: both_ends(&self.keys),
            former: both_ends(&self.former),
        }
    }

    fn write(&self, out: Writer) -> Writer {
        let out = write_many(out, &self.keys, |out, key| out.add(&key.to_bytes()));
        write_many(out, &self.former, |out, (kind, member)| {
            member.write(out.add(&[*kind as u8]))
        })
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self {
            keys: read_many(reader, 2 * SHARED, KeyName::read)?,
            former: read_many(reader, 2 * SHARED, |reader| {
                Ok((Kind::read(reader)?, Member::read(reader)?))
            })?,
        })
    }
}

fn both_ends<T: Clone>(all: &[T]) -> Vec<T> {
    let oldest = all.len().min(SHARED);
    let newest = all.len().saturating_sub(SHARED).max(oldest);
    [&all[..oldest], &all[newest..]].concat()
}

/// The content of a link, without its signatures and hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Roster {
    pub before: MembersName,
    pub number: u64,
    pub main: MainPublic,
    pub words: DeviceId,
    pub words_by: Signer,
    pub devices: Vec<Member>,
    pub machines: Vec<Member>,
    /// Always empty after the first link.
    pub past: Past,
}

impl Roster {
    pub fn of(&self, kind: Kind) -> &Vec<Member> {
        match kind {
            Kind::Device => &self.devices,
            Kind::Machine => &self.machines,
        }
    }

    pub fn everybody(&self) -> impl Iterator<Item = &Member> {
        self.devices.iter().chain(&self.machines)
    }

    fn is_device(&self, signer: Signer) -> bool {
        self.devices.iter().any(|m| m.device.signer == signer)
    }
}

/// One link of the chain, with a good signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    pub(crate) roster: Roster,
    by: Signer,
    /// Somebody who has the words signed this link too.
    with_words: bool,
    copy: [u8; 32],
    words_letter: [u8; 32],
    letters: Vec<[u8; 32]>,
    name: MembersName,
    bytes: Vec<u8>,
}

impl Members {
    pub fn name(&self) -> MembersName {
        self.name
    }

    pub fn number(&self) -> u64 {
        self.roster.number
    }

    pub fn main(&self) -> MainPublic {
        self.roster.main
    }

    pub fn devices(&self) -> &[Member] {
        &self.roster.devices
    }

    pub fn machines(&self) -> &[Member] {
        &self.roster.machines
    }

    /// The device that signed this link.
    pub fn signer(&self) -> Signer {
        self.by
    }

    pub fn to_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn device(&self, signer: Signer) -> Option<&Member> {
        self.devices().iter().find(|m| m.device.signer == signer)
    }

    pub(crate) fn role(&self, signer: Signer) -> Option<Role<'_>> {
        let has_it = |m: &&Member| m.device.signer == signer;
        self.device(signer)
            .map(|m| Role::Device(&m.id))
            .or_else(|| {
                self.machines()
                    .iter()
                    .find(has_it)
                    .map(|m| Role::Machine(&m.id))
            })
            .or_else(|| (self.roster.words.signer == signer).then_some(Role::Words))
    }

    /// `old` is the link before, when it is there. Whoever is the same as in it
    /// is not checked again, because that is the slowest part.
    fn read(bytes: &[u8], old: Option<&Self>) -> Result<Self, Refused> {
        if bytes.len() > MOST_CHANGE {
            return Err(Refused::NotReadable);
        }
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let by = read_signer(&mut reader)?;
        let signature = Signature::from_bytes(reader.array()?);
        by.check(LINK, reader.rest(), &signature)?;
        let by_words = reader.array()?;
        let content = reader.rest();

        let before = MembersName::read(&mut reader)?;
        let number = u64::from_be_bytes(reader.array()?);
        let main = MainPublic::read(&mut reader)?;
        let words = read_device(&mut reader)?;
        let words_by = read_signer(&mut reader)?;
        let old = old.into_iter().flat_map(|old| old.roster.everybody());
        let old = old.map(|m| {
            let bytes = m.write(Writer::with_space(Member::LENGTH));
            (bytes.finish_public(), m)
        });
        let old = old.collect::<HashMap<_, _>>();
        let mut people = || {
            let count = usize::from(u16::from_be_bytes(reader.array()?));
            if count > MOST_MEMBERS {
                return Err(Refused::NotReadable);
            }
            let one = |_| {
                let bytes = reader.slice(Member::LENGTH)?;
                old.get(bytes).map_or_else(
                    || Member::read(&mut Reader::new(bytes)),
                    |same| Ok((*same).clone()),
                )
            };
            (0..count).map(one).collect()
        };
        let (devices, machines): (Vec<_>, _) = (people()?, people()?);
        let copy = reader.array()?;
        let words_letter = reader.array()?;
        let letters = devices.iter().map(|_| reader.array());
        let letters = letters.collect::<Result<_, _>>()?;
        let past = match number {
            1 => Past::read(&mut reader)?,
            _ => Past::default(),
        };
        reader.end()?;

        let with_words = by_words != [0; Signature::LENGTH];
        if with_words {
            let signature = Signature::from_bytes(by_words);
            words.signer.check(NEW_WORDS, content, &signature)?;
        }
        let roster = Roster {
            before,
            number,
            main,
            words,
            words_by,
            devices,
            machines,
            past,
        };
        // Nobody is two things at once. The device that signs a link stays in
        // it, and so does the one that set the words, until there are new ones.
        let mut ids = HashSet::new();
        let mut signers = HashSet::from([roster.words.signer]);
        let alone = roster
            .everybody()
            .all(|m| ids.insert(&m.id) && signers.insert(m.device.signer));
        if !alone || !roster.is_device(by) || !roster.is_device(roster.words_by) {
            return Err(Refused::BadChange);
        }
        Ok(Self {
            roster,
            by,
            with_words,
            copy,
            words_letter,
            letters,
            name: MembersName::of(bytes),
            bytes: bytes.to_vec(),
        })
    }

    pub(crate) fn is_copy(&self, bytes: &[u8]) -> bool {
        part_hash(bytes) == self.copy
    }

    pub(crate) fn is_letter_for(&self, signer: Signer, bytes: &[u8]) -> bool {
        let mut letters = self.devices().iter().zip(&self.letters);
        letters.any(|(m, letter)| m.device.signer == signer && part_hash(bytes) == *letter)
    }
}

/// All links from the first one on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chain {
    links: Vec<Arc<Members>>,
    past: Past,
}

impl Chain {
    /// From the first link on.
    pub fn read<'a>(links: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, Refused> {
        let mut links = links.into_iter();
        let first = Members::read(links.next().ok_or(Refused::NotReadable)?, None)?;
        // The words sign the first link too, because they are new in it.
        if first.number() != 1 || !first.with_words {
            return Err(Refused::BadChange);
        }
        let chain = Self {
            past: first.roster.past.clone(),
            links: vec![Arc::new(first)],
        };
        chain.with(links)
    }

    /// Adds the links that are not known yet.
    pub fn with<'a>(mut self, links: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, Refused> {
        for link in links {
            if !self.knows(MembersName::of(link)) {
                self.append(Members::read(link, Some(self.head()))?)?;
            }
        }
        Ok(self)
    }

    /// The only way to a longer chain, with all rules between two links.
    pub fn append(&mut self, next: Members) -> Result<(), Refused> {
        let (old, new, by) = (&self.head().roster, &next.roster, next.by);
        if new.before != self.head().name || new.number != old.number + 1 {
            return Err(Refused::OtherMembers);
        }
        if !old.is_device(by) {
            return Err(Refused::UnknownDevice);
        }
        // Whoever is not the same as before is new. The device that signs says
        // that it added this one. Nobody gets another receiver or id, and the
        // keys of somebody who left never come back.
        let people_fit = Kind::BOTH.into_iter().all(|kind| {
            new.of(kind).iter().all(|m| {
                old.of(kind).contains(m)
                    || (m.added_by == by && !self.knows_signer(m.device.signer))
            })
        });
        // New words prove that the one who set them has them. Without this, the
        // server alone could make up a chain with the public half of the words.
        let new_words = new.words != old.words;
        let words_by = if new_words { by } else { old.words_by };
        let words_fit = new.words_by == words_by && next.with_words == new_words;
        // Whoever leaves knows the main key, and old words can open it.
        let removed = old.devices.iter().any(|m| !new.devices.contains(m));
        let main_fits = if new.main == old.main {
            !removed && !new_words
        } else {
            new.main.epoch == old.main.epoch + 1
        };
        if !(people_fit && words_fit && main_fits) {
            return Err(Refused::BadChange);
        }
        let mut past = std::mem::take(&mut self.past);
        past.step(&self.head().roster, &next.roster);
        self.past = past;
        self.links.push(Arc::new(next));
        Ok(())
    }

    pub fn head(&self) -> &Members {
        self.links.last().expect("a chain has a first link")
    }

    pub fn links(&self) -> &[Arc<Members>] {
        &self.links
    }

    pub fn past(&self) -> &Past {
        &self.past
    }

    pub fn knows(&self, name: MembersName) -> bool {
        self.links.iter().rev().any(|link| link.name == name)
    }

    /// Somebody who belongs to the user now, or once did.
    pub fn knows_signer(&self, signer: Signer) -> bool {
        let mut former = self.past.former.iter();
        self.head().role(signer).is_some() || former.any(|(_, m)| m.device.signer == signer)
    }

    /// Count (4), and each link with its length (4).
    pub fn write(&self, out: Writer, count: usize) -> Writer {
        write_many(out, &self.links[..count], |out, link| out.part(&link.bytes))
    }

    pub fn read_links<'a>(reader: &mut Reader<'a>) -> Result<Vec<&'a [u8]>, Refused> {
        read_many(reader, usize::MAX, Reader::part)
    }
}

/// What the server shows to one member. All of it is from the same moment.
#[derive(Debug, Clone, Default)]
pub struct ServerView<'a> {
    /// At least the links that this member does not have, oldest first. The last
    /// one is the newest that the server has, also when the member knows it.
    pub links: Vec<&'a [u8]>,
    /// The letter for this device, and the copy. A machine needs neither.
    pub letter: Option<&'a [u8]>,
    pub copy: Option<&'a [u8]>,
    pub let_in: Option<&'a [u8]>,
}

impl ServerView<'_> {
    pub(crate) fn newest(&self) -> Result<MembersName, Refused> {
        let newest = self.links.last().ok_or(Refused::NotReadable)?;
        Ok(MembersName::of(newest))
    }
}

/// Somebody with the 24 words let this one in. It may only read, and only until
/// the next link. It is not a member, so no machine takes orders from it.
///
/// | Bytes | Field |
/// | --- | --- |
/// | 1 | version, now 1 |
/// | 64 | signature of the words, over the rest |
/// | 32 | name of the newest link |
/// | 16 | id |
/// | 32 | signer |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LetIn {
    pub id: Id,
    pub signer: Signer,
}

impl LetIn {
    fn lock(&self, words: &RecoveryKey, head: MembersName) -> Vec<u8> {
        let content = Writer::with_space(80)
            .add(&head.0)
            .id(&self.id)
            .add(&self.signer.to_bytes())
            .finish_public();
        let signature = words.signing().sign(LET_IN, &content);
        Writer::with_space(145)
            .add(&[VERSION])
            .add(&signature.to_bytes())
            .add(&content)
            .finish_public()
    }

    pub(crate) fn open(chain: &Chain, bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let signature = Signature::from_bytes(reader.array()?);
        let head = chain.head();
        head.roster
            .words
            .signer
            .check(LET_IN, reader.rest(), &signature)?;
        if MembersName::read(&mut reader)? != head.name {
            return Err(Refused::OtherMembers);
        }
        let who = Self {
            id: reader.id()?,
            signer: read_signer(&mut reader)?,
        };
        reader.end()?;
        who.is_new(chain).then_some(who).ok_or(Refused::BadChange)
    }

    /// Nobody who was removed comes in like this under the old name.
    fn is_new(&self, chain: &Chain) -> bool {
        !chain.knows_signer(self.signer) && chain.head().roster.everybody().all(|m| m.id != self.id)
    }
}

/// The next link, with the private copy and the letters.
///
/// Save it before you send it. Nothing in it is secret, and it changes nothing
/// on the device that made it. The device follows it like everybody else, when
/// the server has it: [`DeviceList::follow`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    link: Members,
    copy: Vec<u8>,
    words_letter: Vec<u8>,
    letters: Vec<Vec<u8>>,
}

/// What became of a change after a crash. See [`Change::status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    /// The server has it, maybe with later ones after it.
    Accepted,
    /// The server does not have it yet. Send it again, or forget it.
    Pending,
    /// Somebody else was faster. Forget it, and make a new one.
    Different,
}

impl Change {
    /// Locks the main key for everybody, and signs. `words` are there when they
    /// are new in this link.
    pub(crate) fn lock(
        roster: &Roster,
        main: &MainKey,
        copy: Vec<u8>,
        by: &SigningKey,
        words: Option<&RecoveryKey>,
    ) -> Result<Self, CannotLock> {
        let secret = main.lock().to_secret_bytes();
        let letter = |to: Receiver| to.lock(LETTER, secret.as_slice());
        let words_letter = letter(roster.words.receiver)?;
        let letters = roster.devices.iter().map(|m| letter(m.device.receiver));
        let letters = letters.collect::<Result<Vec<_>, _>>()?;

        let people = |out: Writer, people: &[Member]| {
            let count = u16::try_from(people.len()).expect("the caller checked the number");
            let out = out.add(&count.to_be_bytes());
            people.iter().fold(out, |out, m| m.write(out))
        };
        let out = roster.main.write(
            Writer::with_space(1024)
                .add(&roster.before.0)
                .add(&roster.number.to_be_bytes()),
        );
        let out = write_device(out, &roster.words).add(&roster.words_by.to_bytes());
        let out = people(people(out, &roster.devices), &roster.machines)
            .add(&part_hash(&copy))
            .add(&part_hash(&words_letter));
        let out = letters.iter().fold(out, |out, l| out.add(&part_hash(l)));
        let content = match roster.number {
            1 => roster.past.write(out),
            _ => out,
        }
        .finish_public();

        let by_words = words.map_or([0; Signature::LENGTH], |words| {
            words.signing().sign(NEW_WORDS, &content).to_bytes()
        });
        let signed = [&by_words[..], &content].concat();
        let bytes = Writer::with_space(97 + signed.len())
            .add(&[VERSION])
            .add(&by.signer().to_bytes())
            .add(&by.sign(LINK, &signed).to_bytes())
            .add(&signed)
            .finish_public();
        Ok(Self {
            link: Members::read(&bytes, None).map_err(|_| CannotLock::BadChange)?,
            copy,
            words_letter,
            letters,
        })
    }

    pub fn link(&self) -> &Members {
        &self.link
    }

    pub fn copy(&self) -> &[u8] {
        &self.copy
    }

    pub fn letter_for(&self, device: Signer) -> Option<&[u8]> {
        let mut letters = self.link.devices().iter().zip(&self.letters);
        letters
            .find(|(m, _)| m.device.signer == device)
            .map(|(_, letter)| letter.as_slice())
    }

    /// `list` is the list of this device after it followed the server.
    pub fn status(&self, list: &DeviceList) -> ChangeStatus {
        if list.knows(self.link.name) {
            ChangeStatus::Accepted
        } else if list.members().name == self.link.roster.before {
            ChangeStatus::Pending
        } else {
            ChangeStatus::Different
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let out = Writer::with_space(1024 + self.link.bytes.len() + self.copy.len())
            .add(&[VERSION])
            .part(&self.link.bytes)
            .part(&self.copy)
            .part(&self.words_letter);
        let out = self
            .letters
            .iter()
            .fold(out, |out, letter| out.part(letter));
        out.finish_public()
    }

    /// Refuses parts that do not belong to the link.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        if bytes.len() > MOST_CHANGE {
            return Err(Refused::NotReadable);
        }
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let link = Members::read(reader.part()?, None)?;
        let mut part = |expected: &[u8; 32]| {
            let part = reader.part()?;
            (part_hash(part) == *expected)
                .then(|| part.to_vec())
                .ok_or(Refused::BadChange)
        };
        let copy = part(&link.copy)?;
        let words_letter = part(&link.words_letter)?;
        let letters = link.letters.iter().map(part).collect::<Result<_, _>>()?;
        reader.end()?;
        Ok(Self {
            link,
            copy,
            words_letter,
            letters,
        })
    }
}

/// Everything that the server knows about the members. It saves this after each
/// change in one step, before it answers.
///
/// What the server must do besides:
/// - Cut the connection of everybody whose [`role`](Self::role) changed. Somebody
///   who was removed may still get the [`view`](Self::view), and nothing else.
///   So it learns that it was removed. Everything in it is public or locked.
/// - Take only a few changes in a minute, and after a change of one device let
///   the others go first. Otherwise a device in the wrong hands makes one change
///   after the other, and nobody has the time to remove it.
/// - Take entries and envelopes only from the present machine of the session.
/// - Slow down everybody who proves to have the words, before it checks a
///   signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerState {
    chain: Chain,
    newest: Change,
    let_in: Option<(LetIn, Vec<u8>)>,
}

impl ServerState {
    /// A new chain. The server calls this only after the user allowed it on the
    /// machine of the server. There is no other proof that it is really the user.
    pub fn start(change: &[u8]) -> Result<Self, Refused> {
        let newest = Change::from_bytes(change)?;
        Ok(Self {
            chain: Chain::read([&*newest.link.bytes])?,
            newest,
            let_in: None,
        })
    }

    /// The next link. The same one sent again is fine, because an answer can
    /// get lost.
    pub fn apply(&mut self, change: &[u8]) -> Result<(), Refused> {
        self.catch_up(&[], change)
    }

    /// For a server that came back from a backup. A device that knows more
    /// ([`Refused::Older`]) sends all its links ([`DeviceList::links`]), and a
    /// change that it made after them.
    pub fn catch_up(&mut self, links: &[&[u8]], change: &[u8]) -> Result<(), Refused> {
        let newest = Change::from_bytes(change)?;
        if newest.link.name == self.head().name {
            return Ok(());
        }
        let mut chain = self.chain.clone().with(links.iter().copied())?;
        chain.append(newest.link.clone())?;
        *self = Self {
            chain,
            newest,
            let_in: None,
        };
        Ok(())
    }

    pub fn head(&self) -> &Members {
        self.chain.head()
    }

    /// For a member that has the links up to `number`. 0 gives all of them, for
    /// a new device or machine.
    pub fn view(&self, member: Signer, number: u64) -> ServerView<'_> {
        let links = self.chain.links();
        let known = usize::try_from(number).unwrap_or(usize::MAX);
        let links = links[known.min(links.len() - 1)..].iter();
        let letter = self.newest.letter_for(member);
        ServerView {
            links: links.map(|link| link.to_bytes()).collect(),
            letter,
            copy: letter.map(|_| self.newest.copy()),
            let_in: self.let_in.as_ref().map(|(_, bytes)| bytes.as_slice()),
        }
    }

    /// Lets somebody in who has the words. There is only one at a time, and the
    /// next change ends it. All devices show it.
    pub fn let_in(&mut self, bytes: &[u8]) -> Result<(), Refused> {
        self.let_in = Some((LetIn::open(&self.chain, bytes)?, bytes.to_vec()));
        Ok(())
    }

    pub fn role(&self, signer: Signer) -> Option<Role<'_>> {
        self.head().role(signer).or_else(|| {
            let (who, _) = self.let_in.as_ref()?;
            (who.signer == signer).then_some(Role::LetIn(&who.id))
        })
    }

    /// For the one who typed the 24 words, on the own device and never on the
    /// server. The bytes of the server come first through
    /// [`from_bytes`](Self::from_bytes), which checks the whole chain.
    pub fn ask_to_be_let_in(
        &self,
        words: &RecoveryKey,
        who: &LetIn,
    ) -> Result<Vec<u8>, CannotLock> {
        if words.public() != self.head().roster.words {
            return Err(CannotLock::OtherWords);
        }
        who.is_new(&self.chain)
            .then(|| who.lock(words, self.head().name))
            .ok_or(CannotLock::AlreadyKnown)
    }

    /// Opens everything with the 24 words, on the own device like
    /// [`ask_to_be_let_in`](Self::ask_to_be_let_in).
    ///
    /// The letter for the words can only be opened with the words. So when a
    /// device in the wrong hands writes nonsense into it, no other device sees
    /// that. The next change of another device writes it again. Until then the
    /// words open nothing, and this names the device that did it.
    pub fn restore(&self, words: &RecoveryKey) -> Result<OldList, Refused> {
        let head = self.head();
        if words.public() != head.roster.words {
            return Err(Refused::OtherKey);
        }
        let main = open_main(&words.lock_key(), head, &self.newest.words_letter)
            .map_err(|_| Refused::BadPartFrom(Box::new(head.by)))?;
        let (list, complete) = DeviceList::recover(self.chain.clone(), main, self.newest.copy());
        Ok(OldList { list, complete })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let let_in = self.let_in.as_ref().map_or(&[][..], |(_, bytes)| bytes);
        let out = Writer::with_space(1024).add(&[VERSION]);
        self.chain
            .write(out, self.chain.links().len() - 1)
            .part(&self.newest.to_bytes())
            .part(let_in)
            .finish_public()
    }

    /// Checks everything again. So it is also for somebody with the 24 words,
    /// who gets these bytes from a server that is not trusted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let mut links = Chain::read_links(&mut reader)?;
        let newest = Change::from_bytes(reader.part()?)?;
        let let_in = reader.part()?;
        reader.end()?;
        links.push(&newest.link.bytes);
        let mut state = Self {
            chain: Chain::read(links)?,
            newest,
            let_in: None,
        };
        if !let_in.is_empty() {
            state.let_in(let_in)?;
        }
        Ok(state)
    }
}

fn part_hash(part: &[u8]) -> [u8; 32] {
    hash(PART, part)
}

pub(crate) fn read_signer(reader: &mut Reader<'_>) -> Result<Signer, Refused> {
    Signer::from_bytes(reader.array()?).map_err(|_| Refused::NotReadable)
}

pub(crate) fn write_device(out: Writer, device: &DeviceId) -> Writer {
    out.add(&device.signer.to_bytes())
        .add(&device.receiver.to_bytes())
}

pub(crate) fn read_device(reader: &mut Reader<'_>) -> Result<DeviceId, Refused> {
    Ok(DeviceId {
        signer: read_signer(reader)?,
        receiver: Receiver::from_bytes(reader.array()?).map_err(|_| Refused::NotReadable)?,
    })
}

/// The number of things (4), and then each of them.
pub(crate) fn write_many<T>(
    out: Writer,
    items: &[T],
    write: impl Fn(Writer, &T) -> Writer,
) -> Writer {
    let count = u32::try_from(items.len()).expect("nobody has so many");
    items.iter().fold(out.add(&count.to_be_bytes()), write)
}

pub(crate) fn read_many<'a, T>(
    reader: &mut Reader<'a>,
    most: usize,
    read: impl Fn(&mut Reader<'a>) -> Result<T, Refused>,
) -> Result<Vec<T>, Refused> {
    let count = u32::from_be_bytes(reader.array()?) as usize;
    if count > most {
        return Err(Refused::NotReadable);
    }
    (0..count).map(|_| read(reader)).collect()
}
