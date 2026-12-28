//! The signed chain: who belongs to the user, and what the server keeps.
//!
//! Every change of the list of devices is one link. A link names the link
//! before it, and a device of that link signs it. So nobody can leave a link
//! out, change it or put it somewhere else, and somebody who was removed can
//! never sign the next one. Everybody has all links from the first one on, and
//! checks each new one with the same rules (`Chain::add`). So two honest devices
//! that see the same links decide the same. A bad server can show each of them
//! other links. Then neither follows the other one any more, and both say so.
//!
//! **One id belongs to one signer, for ever.** An id or a signer that was once
//! in the chain never comes back. Somebody who is paired again has a new id and
//! new keys. So the id of a machine says who may sign for it, at any time.
//!
//! **Only the chain says who belongs to the user.** The private copy fills in
//! what the chain names already: the names of members, and older main keys.
//!
//! **A phone takes nothing away.** Whoever has the unlocked phone of the user must
//! not lock the user out (decision 0072). So a link of a phone removes nobody. It
//! adds phones and machines, but no computer, which could do all this for it
//! ([`Kind::may_add`]). And it keeps the main key, the words, and the letter for the
//! words as they are. So the words still open what they opened before. Everybody
//! checks this (`Chain::add`), and nobody has to trust the app of the phone or the
//! server. The first link of a phone makes a main key and this letter, like the one
//! of a computer. Only the phone itself is in it.
//!
//! An honest phone needs the main key and this letter for its next link. It gets both
//! with the link before ([`crate::devices`]), and waits until it has them.
//!
//! What a phone in the wrong hands can still do, until a computer removes it:
//!
//! - Fill the list, so that there is no place for anybody else. A computer removes
//!   all of them in one link.
//! - Write rubbish into the letters of the devices and into the copy. A new device
//!   or one that was off then lacks a main key, and another phone may have to wait.
//!   The next link of a computer makes it good again. When the user has no other
//!   device, nobody does. Then the words still open the present main key, but older
//!   ones are gone, for example those from before a new start.
//! - Make one link after the other. See [`ServerState`] for what the server does.
//! - Be the first one after the server came back from a backup. Then everybody who
//!   was added since is out, also a computer.
//!
//! A phone also adds no computer when somebody types the 24 words on it. They are
//! often in the same phone. A user who has no computer in the list types them on
//! the new computer, and starts again with it.
//!
//! What no rule here can prevent: a computer in the wrong hands can remove all
//! others or set new words, before the user acts. The way out is a new start
//! ([`ServerState::start`]), which the user allows on the machine of the
//! server. It can be made with any good device, also with one that was removed,
//! or with the 24 words. The user takes a computer when there is one, or types the
//! words on one: a phone that started again cannot add the computers. It carries
//! over the older main keys and everybody who left, as far as [`SHARED`] allows. For
//! a device that is still in the list, [`DeviceList::is_complete`] says before
//! whether something will be missing.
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
//! | 2 + 145 each | the devices, in the order in which they came |
//! | 2 + 145 each | the machines, in the same way |
//! | 32 | hash of the private copy |
//! | 32 | hash of the letter for the words |
//! | 32 each | hashes of the letters, one for each device in the same order |
//! | 4 + 24 each | only in the first link: names of older main keys |
//! | 4 + 145 each | only in the first link: former members |
//!
//! | Member, bytes | Field |
//! | --- | --- |
//! | 1 | [`Kind`]: 1 is a machine, 2 a computer, 3 a phone |
//! | 16 | id |
//! | 32 + 32 | signer and receiver |
//! | 32 | the device that added it |
//! | 32 | hash of its name, see [`crate::devices`] |
//!
//! The name of a link is the SHA-256 of a label and all its bytes. A
//! [`Change`] is version (1), the link, and its parts: the copy, the letter for
//! the words, and the letters. Each has its length (4) in front. A saved
//! [`ServerState`] is version (1), all links (count (4), and each with its length
//! (4)), the parts of the newest link or nothing (length (4) in front of all of
//! them), and the [`LetIn`]s (count (4), and each with its length (4)).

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
    recovery::RecoveryKey,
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
/// middle, and [`DeviceList::is_complete`] says so. A bad computer needs more than
/// 1,000 links before and 1,000 links after a real one for that, because a link
/// brings at most one main key and one member. The server takes only a few links
/// in a minute. So this needs many hours, and everybody sees it.
pub const SHARED: usize = 1_000;
/// With all limits above, a whole change stays below this, and so do
/// [`MOST_LINKS`] full links together.
const MOST_CHANGE: usize = 4 * 1024 * 1024;
/// So many links in one call of [`ServerState::catch_up`].
pub(crate) const MOST_LINKS: usize = 100;
/// So many uses of the 24 words are kept.
const MOST_LET_INS: usize = 10;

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
    /// The new one and the device that added it agreed on this.
    pub kind: Kind,
    pub id: Id,
    pub device: DeviceId,
    pub added_by: Signer,
    /// The private copy has the name for it.
    pub(crate) name: [u8; 32],
}

impl Member {
    const LENGTH: usize = 1 + ID + 128;

    fn write(&self, out: Writer) -> Writer {
        write_device(out.add(&[self.kind as u8]).id(&self.id), &self.device)
            .add(&self.added_by.to_bytes())
            .add(&self.name)
    }

    fn is(&self, bytes: &[u8]) -> bool {
        let own = self.write(Writer::with_space(Self::LENGTH));
        own.finish_public() == bytes
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self {
            kind: Kind::read(reader)?,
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
    /// Reads everything, and is the only one who may change the list. Check this
    /// before you read the change.
    Device(&'a Id),
    /// Writes envelopes and entries for this id, and reads only its own.
    Machine(&'a Id),
    /// See [`LetIn`]. This one may only read.
    LetIn(&'a Id),
    /// Somebody who has the 24 words. This one gets the bytes of the
    /// [`ServerState`], may let somebody in, and gets nothing else. For
    /// everything else it needs a [`LetIn`], and everybody sees that.
    Words,
    /// Somebody who left. This one gets the [`ServerView`] and nothing else, so
    /// that it learns this. All of it is public or locked. A stranger, who has
    /// no role, gets nothing.
    Removed,
}

/// What the chain knows about everything that is no longer there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Past {
    /// The main keys before the present one, oldest first.
    pub keys: Vec<KeyName>,
    /// In the order in which they left.
    pub former: Vec<Arc<Member>>,
}

impl Past {
    pub fn step(&mut self, old: &Roster, new: &Roster) {
        if old.main != new.main {
            self.keys.push(old.main.name());
        }
        let [left, _] = old.compare(new);
        self.former.extend(left.into_iter().cloned());
    }

    /// The part that fits into a copy and a first link.
    pub fn shared(&self) -> Self {
        Self {
            keys: both_ends(&self.keys),
            former: both_ends(&self.former),
        }
    }

    pub fn is_all_shared(&self) -> bool {
        self.keys.len().max(self.former.len()) <= 2 * SHARED
    }

    fn write(&self, out: Writer) -> Writer {
        let out = write_many(out, &self.keys, |out, key| out.add(&key.to_bytes()));
        write_many(out, &self.former, |out, member| member.write(out))
    }

    fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self {
            keys: read_many(reader, 2 * SHARED, KeyName::read)?,
            former: read_many(reader, 2 * SHARED, |reader| {
                Member::read(reader).map(Arc::new)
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
    pub devices: Vec<Arc<Member>>,
    pub machines: Vec<Arc<Member>>,
    /// Always empty after the first link.
    pub past: Past,
}

impl Roster {
    pub fn everybody(&self) -> impl Iterator<Item = &Arc<Member>> {
        self.devices.iter().chain(&self.machines)
    }

    /// Who left, and who came. Everybody else keeps the place, so this is quick
    /// also for a full list. Whoever has another place counts as both.
    pub fn compare<'a>(&'a self, new: &'a Self) -> [Vec<&'a Arc<Member>>; 2] {
        let (mut left, mut came) = (Vec::new(), Vec::new());
        for (old, new) in [
            (&self.devices, &new.devices),
            (&self.machines, &new.machines),
        ] {
            let mut new = new.iter().peekable();
            left.extend(old.iter().filter(|m| new.next_if_eq(m).is_none()));
            came.extend(new);
        }
        [left, came]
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

    pub fn devices(&self) -> &[Arc<Member>] {
        &self.roster.devices
    }

    pub fn machines(&self) -> &[Arc<Member>] {
        &self.roster.machines
    }

    /// The device that signed this link.
    pub fn signer(&self) -> Signer {
        self.by
    }

    pub fn to_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn device(&self, signer: Signer) -> Option<&Arc<Member>> {
        self.devices().iter().find(|m| m.device.signer == signer)
    }

    pub(crate) fn machine(&self, id: &Id) -> Option<&Arc<Member>> {
        self.machines().iter().find(|m| m.id == *id)
    }

    pub(crate) fn role(&self, signer: Signer) -> Option<Role<'_>> {
        let mut machines = self.machines().iter();
        self.device(signer)
            .map(|m| Role::Device(&m.id))
            .or_else(|| {
                let machine = machines.find(|m| m.device.signer == signer);
                machine.map(|m| Role::Machine(&m.id))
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
        let mut people = |old: &[Arc<Member>]| {
            let count = usize::from(u16::from_be_bytes(reader.array()?));
            if count > MOST_MEMBERS {
                return Err(Refused::NotReadable);
            }
            let mut old = old.iter();
            let one = |_| {
                let bytes = reader.slice(Member::LENGTH)?;
                let same = old.find(|m| m.is(bytes)).cloned();
                let new = || Member::read(&mut Reader::new(bytes)).map(Arc::new);
                same.map_or_else(new, Ok)
            };
            (0..count).map(one).collect::<Result<Vec<_>, _>>()
        };
        let devices = people(old.map_or(&[], Self::devices))?;
        let machines = people(old.map_or(&[], Self::machines))?;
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
        // Everybody is in the list for their kind. The device that signs a link
        // stays in it, and so does the one that set the words, until there are new
        // ones.
        let kinds_fit = roster.devices.iter().all(|m| m.kind.is_device())
            && !roster.machines.iter().any(|m| m.kind.is_device());
        if !(kinds_fit && roster.is_device(by) && roster.is_device(roster.words_by)) {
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

    pub(crate) fn is_letter_for_words(&self, bytes: &[u8]) -> bool {
        part_hash(bytes) == self.words_letter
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
    /// Everybody who was ever here.
    ids: HashMap<Id, Signer>,
    /// The same, and all words.
    signers: HashSet<Signer>,
}

impl Chain {
    pub fn read<'a>(links: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, Refused> {
        let mut links = links.into_iter();
        let first = links.next().ok_or(Refused::NotReadable)?;
        let mut chain = Self::begin(Members::read(first, None)?)?;
        links.try_for_each(|link| chain.add(link))?;
        Ok(chain)
    }

    /// The rules for the first link. The words sign it too, because they are new
    /// in it. Only the device that makes it is there.
    fn begin(first: Members) -> Result<Self, Refused> {
        let roster = &first.roster;
        let mut chain = Self {
            links: Vec::new(),
            past: roster.past.clone(),
            ids: HashMap::new(),
            signers: HashSet::from([roster.words.signer]),
        };
        let former = roster.past.former.iter();
        let people_fit = former.chain(roster.everybody()).all(|m| {
            let fits = chain.can_start(&m.id, m.device.signer);
            chain.remember(m);
            fits
        });
        let is_first = roster.number == 1 && roster.before == MembersName::FIRST;
        let alone = roster.everybody().count() == 1;
        if !(is_first && alone && first.with_words && people_fit) {
            return Err(Refused::BadChange);
        }
        chain.links.push(Arc::new(first));
        Ok(chain)
    }

    /// The next link, with all rules between two links. This is the only way to
    /// a longer chain.
    pub fn add(&mut self, link: &[u8]) -> Result<(), Refused> {
        let next = Members::read(link, Some(self.head()))?;
        let (old, new, by) = (&self.head().roster, &next.roster, next.by);
        if new.before != self.head().name || new.number != old.number + 1 {
            return Err(Refused::OtherMembers);
        }
        let Some(signer) = self.head().device(by) else {
            return Err(Refused::UnknownDevice);
        };
        // Whoever is not the same as before is new. The device that signs says
        // that it added this one. Nobody gets another receiver or id, and nobody
        // is two things at once. There is at most one, so that a link of a bad
        // device does not cost much more than an honest one, for everybody and
        // for ever.
        let [left, came] = old.compare(new);
        let people_fit = came.len() <= 1
            && came.iter().all(|m| {
                let signer = m.device.signer;
                let is_new = self.is_new(&m.id, signer) && signer != new.words.signer;
                is_new && m.added_by == by
            });
        // New words prove that the one who set them has them. Without this, the
        // server alone could make up a chain with the public half of the words.
        let new_words = new.words != old.words;
        let words_by = if new_words { by } else { old.words_by };
        let words_fit = new.words_by == words_by
            && next.with_words == new_words
            && !(new_words && self.knows_signer(new.words.signer));
        // Whoever has the unlocked phone cannot lock the user out. It keeps the main
        // key, so it has no new words either. And nobody but the user could see that
        // the letter for the words is bad.
        let phone_fits = left.is_empty()
            && came.iter().all(|m| signer.kind.may_add(m.kind))
            && new.main == old.main
            && next.words_letter == self.head().words_letter;
        let signer_fits = signer.kind != Kind::Phone || phone_fits;
        // Whoever leaves knows the main key, and old words can open it.
        let removed = left.iter().any(|m| m.kind.is_device());
        let main_fits = if new.main == old.main {
            !removed && !new_words
        } else {
            new.main.epoch == old.main.epoch + 1
        };
        if !(people_fit && words_fit && signer_fits && main_fits) {
            return Err(Refused::BadChange);
        }
        let came = came.into_iter().cloned().collect::<Vec<_>>();
        came.iter().for_each(|m| self.remember(m));
        self.signers.insert(next.roster.words.signer);
        let old = self.links.last().expect("a chain has a first link");
        self.past.step(&old.roster, &next.roster);
        self.links.push(Arc::new(next));
        Ok(())
    }

    /// Adds a link that may be known already.
    pub fn take(&mut self, link: &[u8]) -> Result<(), Refused> {
        match self.knows(MembersName::of(link)) {
            true => Ok(()),
            false => self.add(link),
        }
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

    fn link(&self, name: MembersName) -> Option<&Members> {
        let mut links = self.links.iter().rev();
        links.find(|link| link.name == name).map(Arc::as_ref)
    }

    pub fn knows(&self, name: MembersName) -> bool {
        self.link(name).is_some()
    }

    fn remember(&mut self, m: &Member) {
        self.ids.insert(m.id.clone(), m.device.signer);
        self.signers.insert(m.device.signer);
    }

    pub fn knows_signer(&self, signer: Signer) -> bool {
        self.signers.contains(&signer)
    }

    /// Neither the id nor the signer was ever here.
    pub fn is_new(&self, id: &Id, signer: Signer) -> bool {
        !self.ids.contains_key(id) && !self.knows_signer(signer)
    }

    /// A new start is made by somebody new, or by somebody who was here with the
    /// same id and signer.
    pub fn can_start(&self, id: &Id, signer: Signer) -> bool {
        self.ids.get(id) == Some(&signer) || self.is_new(id, signer)
    }

    /// Count (4), and each link with its length (4).
    pub fn write(&self, out: Writer) -> Writer {
        write_many(out, &self.links, |out, link| out.part(&link.bytes))
    }

    pub fn read_from(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        Self::read(read_many(reader, usize::MAX, Reader::part)?)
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
    /// The last uses of the 24 words.
    pub let_ins: Vec<&'a [u8]>,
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
/// The server keeps the last ones also after the next link, and shows them to
/// everybody. So each device sees that somebody used the words. An app saves
/// which ones it has shown.
///
/// | Bytes | Field |
/// | --- | --- |
/// | 1 | version, now 1 |
/// | 64 | signature of the words, over the rest |
/// | 32 | name of the link that was the newest |
/// | 16 | id |
/// | 32 | signer |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LetIn {
    pub id: Id,
    pub signer: Signer,
    /// The number of the link that was the newest.
    pub number: u64,
}

impl LetIn {
    fn lock(words: &RecoveryKey, head: MembersName, id: &Id, signer: Signer) -> Vec<u8> {
        let content = Writer::with_space(80)
            .add(&head.0)
            .id(id)
            .add(&signer.to_bytes())
            .finish_public();
        let signature = words.signing().sign(LET_IN, &content);
        Writer::with_space(145)
            .add(&[VERSION])
            .add(&signature.to_bytes())
            .add(&content)
            .finish_public()
    }

    /// The words that counted at that time signed it.
    pub(crate) fn open(chain: &Chain, bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let signature = Signature::from_bytes(reader.array()?);
        let content = reader.rest();
        let link = chain.link(MembersName::read(&mut reader)?);
        let link = link.ok_or(Refused::OtherMembers)?;
        let words = link.roster.words.signer;
        words.check(LET_IN, content, &signature)?;
        let who = Self {
            id: reader.id()?,
            signer: read_signer(&mut reader)?,
            number: link.number(),
        };
        reader.end()?;
        Ok(who)
    }
}

/// The next link, with the private copy and the letters.
///
/// Save it before you send it. Nothing in it is secret, and it changes nothing
/// on the device that made it. The device follows it like everybody else, when
/// the server has it. Give it to [`DeviceList::follow`] too. So this device gets
/// a main key that it made itself, also when the server shows it only later links.
/// Throw the change away when [`status`](Self::status) is not `Pending`, and the
/// new list is saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    link: Members,
    parts: Locked,
}

/// The copy and the letters of one link. The link has a hash of each.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Locked {
    copy: Vec<u8>,
    for_words: Vec<u8>,
    letters: Vec<Vec<u8>>,
}

impl Locked {
    fn letter_for(&self, link: &Members, device: Signer) -> Option<&[u8]> {
        let mut letters = link.devices().iter().zip(&self.letters);
        letters
            .find(|(m, _)| m.device.signer == device)
            .map(|(_, letter)| letter.as_slice())
    }

    fn write(&self, out: Writer) -> Writer {
        let out = out.part(&self.copy).part(&self.for_words);
        let letters = self.letters.iter();
        letters.fold(out, |out, letter| out.part(letter))
    }

    /// Refuses parts that do not belong to the link.
    fn read(link: &Members, mut reader: Reader<'_>) -> Result<Self, Refused> {
        let mut part = |expected: &[u8; 32]| {
            let part = reader.part()?;
            (part_hash(part) == *expected)
                .then(|| part.to_vec())
                .ok_or(Refused::BadChange)
        };
        let copy = part(&link.copy)?;
        let for_words = part(&link.words_letter)?;
        let letters = link.letters.iter().map(part).collect::<Result<_, _>>()?;
        reader.end()?;
        Ok(Self {
            copy,
            for_words,
            letters,
        })
    }
}

/// What became of a change after a crash. See [`Change::status`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    /// The server has it, maybe with later ones after it.
    Accepted,
    /// The server did not show it yet. Send the same one again. Do not make
    /// another one instead, because this one may still arrive.
    Pending,
    /// Somebody else was faster, or this is a new start, which is another chain (see
    /// [`DeviceList::started`]). Forget it, and make a new one. New words in it
    /// do not count: tell the user to throw them away.
    Different,
}

impl Change {
    /// The main key, locked for a device or for the words.
    pub(crate) fn letter(main: &MainKey, to: Receiver) -> Result<Vec<u8>, CannotLock> {
        to.lock(LETTER, main.lock().to_secret_bytes().as_slice())
    }

    /// Locks the main key for all devices, and signs. `words` are there when they
    /// are new in this link.
    pub(crate) fn lock(
        roster: &Roster,
        main: &MainKey,
        copy: Vec<u8>,
        for_words: Vec<u8>,
        by: &SigningKey,
        words: Option<&RecoveryKey>,
    ) -> Result<Self, CannotLock> {
        let letters = roster.devices.iter();
        let letters = letters.map(|m| Self::letter(main, m.device.receiver));
        let letters = letters.collect::<Result<Vec<_>, _>>()?;

        let people = |out: Writer, people: &[Arc<Member>]| {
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
            .add(&part_hash(&for_words));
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
            parts: Locked {
                copy,
                for_words,
                letters,
            },
        })
    }

    pub fn link(&self) -> &Members {
        &self.link
    }

    pub fn copy(&self) -> &[u8] {
        &self.parts.copy
    }

    pub fn letter_for(&self, device: Signer) -> Option<&[u8]> {
        self.parts.letter_for(&self.link, device)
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
        let space = 1024 + self.link.bytes.len() + self.parts.copy.len();
        let out = Writer::with_space(space).add(&[VERSION]);
        self.parts.write(out.part(&self.link.bytes)).finish_public()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        if bytes.len() > MOST_CHANGE {
            return Err(Refused::NotReadable);
        }
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let link = Members::read(reader.part()?, None)?;
        let parts = Locked::read(&link, reader)?;
        Ok(Self { link, parts })
    }
}

/// Everything that the server knows about the members. It saves this after each
/// change in one step, before it answers.
///
/// What the server must do besides:
/// - Ask for the [`role`](Self::role) of everybody who connects, and do for this
///   one only what [`Role`] says. After a change, cut every connection that has
///   another role now.
/// - Take only a few changes in a minute, and after a change of one device let
///   the others go first. Otherwise a device in the wrong hands makes one change
///   after the other, and nobody has the time to remove it.
/// - Take an envelope only from the machine that it names, and an entry only from
///   the machine whose session it is. An entry that is sent again takes the place
///   of the old one with the same number.
/// - Keep what a former machine wrote, until a device wants it to go.
/// - Slow down everybody who proves to have the words, before it checks a
///   signature.
/// - After a start from a backup, take no change until the user agreed on the
///   machine of the server, and ask everybody for the number of their newest link
///   first. **Whoever makes the first change decides.** Somebody who was removed
///   since then is still in the old list. And a good device that was off undoes
///   the removal, without knowing it: the lost phone is a device again, and old
///   words count again. The others notice it and refuse. So show the list to the
///   user before anybody is paired again. And ask for a computer first: when a phone
///   makes the first change, it cannot pair a computer again that it left behind.
/// - Allow [`catch_up`](Self::catch_up) only then. Somebody who was added after
///   the backup is a stranger to this server. So take the links on a copy, and ask
///   for the role in the copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerState {
    chain: Chain,
    /// The parts of the newest link. They are missing after
    /// [`catch_up`](Self::catch_up), until the next change.
    parts: Option<Locked>,
    /// Oldest first.
    let_ins: Vec<(LetIn, Vec<u8>)>,
}

impl ServerState {
    /// A new chain. The server calls this only after the user allowed it on the
    /// machine of the server. There is no other proof that it is really the user.
    pub fn start(change: &[u8]) -> Result<Self, Refused> {
        let Change { link, parts } = Change::from_bytes(change)?;
        Ok(Self {
            chain: Chain::begin(link)?,
            parts: Some(parts),
            let_ins: Vec::new(),
        })
    }

    /// The next link. The same one sent again is fine, because an answer can
    /// get lost.
    pub fn apply(&mut self, change: &[u8]) -> Result<(), Refused> {
        let Change { link, parts } = Change::from_bytes(change)?;
        if link.name != self.head().name {
            self.chain.add(&link.bytes)?;
        }
        self.parts = Some(parts);
        Ok(())
    }

    /// For a server that came back from a backup. A device that knows more
    /// ([`Refused::Older`]) sends its next links ([`DeviceList::links`]), again
    /// and again until the server has all of them, and then a change
    /// ([`apply`](Self::apply)).
    ///
    /// One call takes at most 100 links, which can be full ones. Do all calls on
    /// a copy, and save it after the change. In between, the newest link may be
    /// one from before a removal, and the removed device could go on from there.
    pub fn catch_up(&mut self, links: &[&[u8]]) -> Result<(), Refused> {
        let size = links.iter().map(|link| link.len()).sum::<usize>();
        if links.len() > MOST_LINKS || size > MOST_CHANGE {
            return Err(Refused::NotReadable);
        }
        let mut chain = self.chain.clone();
        links.iter().try_for_each(|link| chain.take(link))?;
        if chain.head().name != self.head().name {
            self.parts = None;
        }
        self.chain = chain;
        Ok(())
    }

    pub fn head(&self) -> &Members {
        self.chain.head()
    }

    /// Full-history link bytes, including the per-link overhead of the reader.
    pub fn link_bytes(&self, overhead: usize) -> usize {
        self.chain
            .links()
            .iter()
            .map(|link| link.to_bytes().len() + overhead)
            .sum()
    }

    /// A phone can repair shared recovery data without adding anyone.
    pub fn phone_refresh_signer(&self) -> Option<Signer> {
        let [.., previous, head] = self.chain.links() else {
            return None;
        };
        let signer = head.signer();
        let phone = previous
            .device(signer)
            .is_some_and(|member| member.kind == Kind::Phone);
        let refresh = previous.devices().len() == head.devices().len()
            && previous.machines().len() == head.machines().len();
        (phone && refresh).then_some(signer)
    }

    /// For a member that has the links up to `number`. 0 gives all of them, for
    /// a new device or machine.
    pub fn view(&self, member: Signer, number: u64) -> ServerView<'_> {
        self.view_page(member, number, usize::MAX).0
    }

    /// Like `view`, but holds at most `limit` links. Private parts and uses of
    /// the words come only on the last page.
    pub fn view_page(&self, member: Signer, number: u64, limit: usize) -> (ServerView<'_>, bool) {
        let links = self.chain.links();
        let known = usize::try_from(number).unwrap_or(usize::MAX);
        // Whoever left sees the link that says so, and none after it.
        let is_there = |link: &Arc<Members>| {
            let mut all = link.roster.everybody();
            all.any(|m| m.device.signer == member)
        };
        let last = links.iter().rposition(is_there);
        let end = last.map_or(links.len(), |last| links.len().min(last + 2));
        let start = known.min(end - 1);
        let page_end = end.min(start.saturating_add(limit.max(1)));
        let more = page_end != end;
        let links = links[start..page_end].iter();
        let parts = if more { None } else { self.parts.as_ref() };
        let letter = parts.and_then(|parts| parts.letter_for(self.head(), member));
        let let_ins = if more { &[][..] } else { &self.let_ins[..] };
        (
            ServerView {
                links: links.map(|link| link.to_bytes()).collect(),
                letter,
                copy: letter.and_then(|_| parts.map(|parts| parts.copy.as_slice())),
                let_ins: let_ins.iter().map(|(_, bytes)| &**bytes).collect(),
            },
            more,
        )
    }

    /// Checks a signed confirmation against the current list.
    pub fn check_confirmation(
        &self,
        bytes: &[u8],
    ) -> Result<(Id, crate::devices::Agreement), Refused> {
        self.chain.check_confirmation(bytes)
    }

    /// Lets somebody in who has the words. There is only one at a time, and the
    /// next change ends it.
    pub fn let_in(&mut self, bytes: &[u8]) -> Result<(), Refused> {
        let who = LetIn::open(&self.chain, bytes)?;
        if who.number != self.head().number() {
            return Err(Refused::ListChanged);
        }
        // Nobody who was removed comes in like this under the old name.
        if !self.chain.is_new(&who.id, who.signer) {
            return Err(Refused::BadChange);
        }
        self.let_ins.retain(|(known, _)| *known != who);
        self.let_ins.push((who, bytes.to_vec()));
        let old = self.let_ins.len().saturating_sub(MOST_LET_INS);
        self.let_ins.drain(..old);
        Ok(())
    }

    /// `None` is a stranger.
    pub fn role(&self, signer: Signer) -> Option<Role<'_>> {
        let is_former = || {
            let mut former = self.chain.past().former.iter();
            former.any(|m| m.device.signer == signer)
        };
        let let_in = self
            .let_ins
            .last()
            .filter(|(who, _)| who.signer == signer && who.number == self.head().number());
        self.head()
            .role(signer)
            .or_else(|| let_in.map(|(who, _)| Role::LetIn(&who.id)))
            .or_else(|| is_former().then_some(Role::Removed))
    }

    /// For the one who typed the 24 words, on the own device and never on the
    /// server. The bytes of the server come first through
    /// [`from_bytes`](Self::from_bytes), which checks the whole chain. `id` and
    /// `signer` are new ones.
    pub fn ask_to_be_let_in(
        &self,
        words: &RecoveryKey,
        id: &Id,
        signer: Signer,
    ) -> Result<Vec<u8>, CannotLock> {
        if words.public() != self.head().roster.words {
            return Err(CannotLock::OtherWords);
        }
        self.chain
            .is_new(id, signer)
            .then(|| LetIn::lock(words, self.head().name, id, signer))
            .ok_or(CannotLock::AlreadyKnown)
    }

    /// Opens everything with the 24 words, on the own device like
    /// [`ask_to_be_let_in`](Self::ask_to_be_let_in). The list reads every
    /// session, and a new chain can start from it
    /// ([`DeviceList::start_again`]). It changes nothing in the old chain,
    /// because whoever typed the words is no member there.
    ///
    /// Ask the list whether it [is complete](DeviceList::is_complete). A device
    /// in the wrong hands can leave something out of the copy, or write nonsense.
    /// Then older main keys and names are missing. They come back with the next
    /// change of another device.
    ///
    /// The letter for the words can only be opened with the words. So when a
    /// computer in the wrong hands writes nonsense into it, no other device sees
    /// that. The next change of another computer writes it again. Until then the
    /// words open nothing, and this names the computer that did it. A phone cannot
    /// do this, and keeps such a letter as it is.
    pub fn restore(&self, words: &RecoveryKey) -> Result<DeviceList, Refused> {
        let head = self.head();
        if words.public() != head.roster.words {
            return Err(Refused::OtherKey);
        }
        // A phone only keeps the letter. The one who wrote it comes before.
        let links = self.chain.links().iter().rev();
        let same = links.take_while(|link| link.words_letter == head.words_letter);
        let by = same.last().map_or(head.by, |link| link.by);
        let bad = || Refused::BadPartFrom(Box::new(by));
        let parts = self.parts.as_ref().ok_or(Refused::PartMissing)?;
        let main = open_main(&words.lock_key(), head, &parts.for_words).map_err(|_| bad())?;
        Ok(DeviceList::recover(self.chain.clone(), main, &parts.copy))
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let parts = self.parts.as_ref().map_or(Vec::new(), |parts| {
            parts.write(Writer::with_space(1024)).finish_public()
        });
        let out = Writer::with_space(1024).add(&[VERSION]);
        let out = self.chain.write(out).part(&parts);
        write_many(out, &self.let_ins, |out, (_, bytes)| out.part(bytes)).finish_public()
    }

    /// Checks everything again. So it is also for somebody with the 24 words,
    /// who gets these bytes from a server that is not trusted.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let chain = Chain::read_from(&mut reader)?;
        let parts = match reader.part()? {
            [] => None,
            parts => Some(Locked::read(chain.head(), Reader::new(parts))?),
        };
        let let_ins = read_many(&mut reader, MOST_LET_INS, |reader| {
            let bytes = reader.part()?;
            Ok((LetIn::open(&chain, bytes)?, bytes.to_vec()))
        })?;
        reader.end()?;
        Ok(Self {
            chain,
            parts,
            let_ins,
        })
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
