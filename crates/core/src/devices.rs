//! The list of devices, as one device or machine knows it.
//!
//! **A device believes only the signed chain ([`crate::members`]) and what it
//! knew before.** The chain names every member and every main key. The private
//! copy only fills in what the chain names: the text of a name, and older main
//! keys. A name or key that does not fit is not taken, and nobody can take away
//! what a device has. The only moments in which a device believes more are
//! those in which the user says so: pairing, and the 24 words.
//!
//! A machine needs nothing private. So it only follows the chain, and it never
//! learns a name or a main key.
//!
//! A device gets two private parts with the newest link:
//!
//! - The **letter**: the secret main key (32 bytes), locked for the receiver of
//!   this device. The label is `essorun/main-letter/1`. The 24 words have a
//!   letter like this too.
//! - The **copy**: the same for all devices. It is locked with a key that comes
//!   from the main key with HKDF-SHA256 and the label `essorun/list-copy/1`.
//!   This label is also the place of the locked text.
//!
//! | Copy, bytes | Field |
//! | --- | --- |
//! | 4 | number of names |
//! | 16, 2, 1 to 400 each | a random salt, the length of the name, the name |
//! | 4 | number of older main keys |
//! | 24 + 32 each | name of the key, and the secret key |
//!
//! The hash of a name in the chain is the SHA-256 of a label, the salt and the
//! name. Without the salt, the server could try out names until one fits.
//!
//! What a device saves ([`DeviceList::to_secret_bytes`]) is version (1), all
//! links (number of links (4), and each with its length (4)), and 0 for a
//! machine. For a device it is 1, and then names and keys as in the copy.
//!
//! | Confirmation, bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 64 | signature, over the rest |
//! | 16 | id of the one who confirms |
//! | 8 | number of its newest link |
//! | 32 | name of this link |

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer, random},
    id::Id,
    keys::{DeviceId, DeviceKeys, KeyName, LockKey, MainKey, MainPublic, Signer, SigningKey},
    lock::{derive, hash, lock_shared, open_shared},
    members::{
        Chain, Change, LETTER, LetIn, MOST_MEMBERS, Member, Members, MembersName, Past, Roster,
        SHARED, ServerView, read_many, write_many,
    },
    name::Name,
    recovery::RecoveryKey,
    sign::{Label, Signature},
};

const COPY: Label = Label::new("essorun/list-copy/1");
const NAME: Label = Label::new("essorun/member-name/1");
const CONFIRMED: Label = Label::new("essorun/list-confirmed/1");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Machine = 1,
    Device = 2,
}

impl Kind {
    pub(crate) const BOTH: [Self; 2] = [Self::Device, Self::Machine];

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        match reader.array()? {
            [1] => Ok(Self::Machine),
            [2] => Ok(Self::Device),
            _ => Err(Refused::NotReadable),
        }
    }
}

/// A device or a machine with its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub id: Id,
    pub device: DeviceId,
    pub name: Name,
}

/// The list of one device or machine. There is no way to change it: a device
/// makes a [`Change`], and follows it when the server has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceList {
    chain: Chain,
    /// A machine has nothing private.
    private: Option<Private>,
}

/// What a device never forgets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Private {
    /// By the hash that the chain has.
    names: HashMap<[u8; 32], Named>,
    keys: HashMap<KeyName, Arc<MainKey>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Named {
    salt: [u8; 16],
    name: Name,
}

/// What changed on the way to the newest list.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct Followed {
    /// Save it before you do anything with it.
    pub list: DeviceList,
    /// One for each new link, oldest first. Show them to the user.
    pub changes: Vec<ListChanges>,
    /// Somebody uses the 24 words. Show this to the user.
    pub let_in: Option<LetIn>,
    pub parts: Parts,
    /// This device knows more than the copy, or the copy is bad. So the 24
    /// words and the other devices miss something. Make an [`Edit::Refresh`].
    pub refresh: bool,
}

/// One link, for the user.
#[derive(Debug, PartialEq, Eq)]
pub struct ListChanges {
    pub by: Known,
    pub added: Vec<(Kind, Known)>,
    /// Somebody who is removed and added with the same id has new keys now.
    pub removed: Vec<(Kind, Known)>,
    pub new_main: bool,
    pub new_words: bool,
}

/// Did a device get its letter and the copy? The new list counts in any case,
/// and the device can make changes with it. A device without the present main
/// key ([`DeviceList::has_main_key`]) makes a new one with its next change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parts {
    /// Yes, or it needs nothing new.
    Good,
    /// The server did not give them, or gave something else. Ask again.
    Missing,
    /// This device signed something that nobody can open. Its program has a
    /// fault, or it is in the wrong hands.
    BadFrom(Signer),
}

/// Does another one have the same list?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    Same,
    /// It has an older one.
    Behind,
    /// Get the newest list first. When it stays like this, it is `Different`.
    Ahead,
    /// Its list does not follow from this one. The server showed something else
    /// to it. Pair it again.
    Different,
}

/// One change of the list.
#[derive(Debug)]
pub enum Edit<'a> {
    Add(Kind, &'a Known),
    /// A machine that takes the id of a former one, and goes on with its
    /// sessions. Ask the user before.
    Replace(&'a Known),
    /// Any number of devices and machines in one step. See also
    /// [`DeviceList::added_by`]. New words are needed when one of them set the
    /// present ones.
    Remove {
        signers: &'a [Signer],
        words: Option<&'a RecoveryKey>,
    },
    NewMain,
    NewWords(&'a RecoveryKey),
    /// Writes the copy and all letters again.
    Refresh,
}

impl DeviceList {
    pub fn members(&self) -> &Members {
        self.chain.head()
    }

    pub fn number(&self) -> u64 {
        self.members().number()
    }

    pub fn main(&self) -> MainPublic {
        self.members().main()
    }

    /// Always `false` for a machine.
    pub fn has_main_key(&self) -> bool {
        self.main_for(self.main().name()).is_some()
    }

    pub(crate) fn main_for(&self, name: KeyName) -> Option<&MainKey> {
        self.private.as_ref()?.keys.get(&name).map(Arc::as_ref)
    }

    pub(crate) fn kind(&self) -> Kind {
        match self.private {
            Some(_) => Kind::Device,
            None => Kind::Machine,
        }
    }

    pub(crate) fn knows(&self, name: MembersName) -> bool {
        self.chain.knows(name)
    }

    /// The name of a member. When this device does not know it, these are the
    /// first letters of the id. A name comes from the device that added the
    /// member, so it proves nothing.
    pub fn name_of(&self, member: &Member) -> Name {
        let names = self.private.as_ref().map(|own| &own.names);
        let name = names.and_then(|names| names.get(&member.name));
        name.map_or_else(
            || Name::new(member.id.short()).expect("an id has only letters and digits"),
            |named| named.name.clone(),
        )
    }

    fn known(&self, member: &Member) -> Known {
        Known {
            id: member.id.clone(),
            device: member.device,
            name: self.name_of(member),
        }
    }

    /// Everybody in the list who is there because of this device: those that it
    /// added, and those that they added. When a device was in the wrong hands,
    /// ask the user about each of them.
    pub fn added_by(&self, device: Signer) -> Vec<&Member> {
        let mut theirs = HashSet::from([device]);
        for link in self.chain.links() {
            for member in link.roster.everybody() {
                if theirs.contains(&member.added_by) {
                    theirs.insert(member.device.signer);
                }
            }
        }
        let now = self.members().roster.everybody();
        now.filter(|m| m.device.signer != device && theirs.contains(&m.device.signer))
            .collect()
    }

    /// For answers and new sessions.
    pub fn present_signer(&self, machine: &Id) -> Option<Signer> {
        let mut machines = self.members().machines().iter();
        machines.find(|m| m.id == *machine).map(|m| m.device.signer)
    }

    /// Everybody who was this machine, oldest first, and then the present one.
    /// Each has its own signer.
    pub(crate) fn history_of(&self, machine: &Id) -> Vec<&Member> {
        let former = self.chain.past().former.iter();
        let former = former.filter(|(kind, _)| *kind == Kind::Machine);
        former
            .map(|(_, m)| m)
            .chain(self.members().machines())
            .filter(|m| m.id == *machine)
            .collect()
    }

    /// The first change of all, for the server. When the server has it, continue
    /// with [`started`](Self::started).
    pub fn start(this: &Known, by: &SigningKey, words: &RecoveryKey) -> Result<Change, CannotLock> {
        Private::default().start(None, this, by, words)
    }

    /// A new chain with everything that this device knows. The other devices
    /// and the machines are paired again, with new keys.
    ///
    /// It also works on a device that was removed. The user must allow it on the
    /// machine of the server ([`ServerState::start`]). `this` can be the same
    /// device as before. The words can be the old ones or new ones.
    ///
    /// [`ServerState::start`]: crate::members::ServerState::start
    pub fn start_again(
        &self,
        this: &Known,
        by: &SigningKey,
        words: &RecoveryKey,
    ) -> Result<Change, CannotLock> {
        let private = self.private.clone().ok_or(CannotLock::OtherKind)?;
        private.start(Some(&self.chain), this, by, words)
    }

    /// The first list of a chain that this device started, after the server took
    /// it. `old` is the list that it made the new start with.
    pub fn started(
        start: &Change,
        old: Option<&Self>,
        keys: &DeviceKeys,
        server: &ServerView<'_>,
    ) -> Result<Followed, Refused> {
        let private = old.and_then(|old| old.private.clone());
        let private = Some(private.unwrap_or_default());
        Self::join(start.link().name(), private, keys, server)
    }

    /// For somebody new, who knows the name of one link from somebody that it
    /// trusts. The server shows all links from the first one on.
    pub(crate) fn join_as(
        kind: Kind,
        trusted: MembersName,
        keys: &DeviceKeys,
        server: &ServerView<'_>,
    ) -> Result<Followed, Refused> {
        let private = (kind == Kind::Device).then(Private::default);
        Self::join(trusted, private, keys, server)
    }

    fn join(
        trusted: MembersName,
        private: Option<Private>,
        keys: &DeviceKeys,
        server: &ServerView<'_>,
    ) -> Result<Followed, Refused> {
        let chain = Chain::read(server.links.iter().copied())?;
        if !chain.knows(trusted) {
            return Err(Refused::OtherMembers);
        }
        let known = chain.links().len();
        Self { chain, private }.arrive(known, keys, server)
    }

    /// Goes to the newest list of the server. This is the only way to a newer
    /// list, also after an own change.
    ///
    /// - [`Refused::Older`]: the server came back from a backup. Make a change,
    ///   and give it to the server with [`links`](Self::links).
    /// - [`Refused::Removed`]: this device was removed. Keep the list, because
    ///   it still opens everything that it opened before.
    /// - [`Refused::OtherMembers`]: the server shows something that does not
    ///   follow from the list of this device. Pair it again.
    pub fn follow(&self, keys: &DeviceKeys, server: &ServerView<'_>) -> Result<Followed, Refused> {
        let newest = server.newest()?;
        if newest != self.members().name() && self.knows(newest) {
            return Err(Refused::Older);
        }
        let next = Self {
            chain: self.chain.clone().with(server.links.iter().copied())?,
            private: self.private.clone(),
        };
        next.arrive(self.chain.links().len(), keys, server)
    }

    /// `known` links are nothing new for the user.
    fn arrive(
        mut self,
        known: usize,
        keys: &DeviceKeys,
        server: &ServerView<'_>,
    ) -> Result<Followed, Refused> {
        let (kind, me) = (self.kind(), keys.id());
        let has_me = |link: &Members| link.roster.of(kind).iter().any(|m| m.device == me);
        let head = self.chain.head();
        let new = &self.chain.links()[known..];
        if !has_me(head) {
            let without = new.iter().find(|link| !has_me(link));
            let by = without.map_or(head.signer(), |link| link.signer());
            return Err(Refused::Removed(Box::new(by)));
        }
        let let_in = server.let_in.map(|bytes| LetIn::open(&self.chain, bytes));
        let let_in = let_in.transpose()?;
        let (mut parts, mut refresh) = (Parts::Good, false);
        let given = server.copy.is_some() || server.letter.is_some();
        let needed = !new.is_empty() || !self.has_main_key();
        if let Some(own) = &mut self.private
            && (given || needed)
        {
            (parts, refresh) = own.take(keys, &self.chain, server);
        }
        let changes = self.chain.links()[known - 1..].windows(2);
        let changes = changes.map(|pair| self.changes(&pair[0], &pair[1]));
        Ok(Followed {
            changes: changes.collect(),
            list: self,
            let_in,
            parts,
            refresh,
        })
    }

    fn changes(&self, old: &Members, new: &Members) -> ListChanges {
        let only_in = |one: &Members, other: &Members| {
            let everybody = Kind::BOTH.into_iter().flat_map(|kind| {
                let people = one.roster.of(kind).iter().map(move |m| (kind, m));
                people.filter(|(kind, m)| !other.roster.of(*kind).contains(m))
            });
            everybody.map(|(kind, m)| (kind, self.known(m))).collect()
        };
        let by = old.device(new.signer()).expect("the chain is checked");
        ListChanges {
            by: self.known(by),
            added: only_in(new, old),
            removed: only_in(old, new),
            new_main: new.main() != old.main(),
            new_words: new.roster.words != old.roster.words,
        }
    }

    /// Everything that the words opened. `copy` belongs to the newest link.
    pub(crate) fn recover(chain: Chain, main: MainKey, copy: &[u8]) -> (Self, bool) {
        let mut private = Private::default();
        private.keep(main);
        let good = private.take_copy(&chain, copy).is_ok();
        let private = Some(private);
        (Self { chain, private }, good)
    }

    /// Makes the next link. It counts when the server took it: send it, and then
    /// [`follow`](Self::follow) it.
    pub fn change(&self, by: &SigningKey, edit: Edit<'_>) -> Result<Change, CannotLock> {
        let mut own = self.private.clone().ok_or(CannotLock::OtherKind)?;
        let head = self.members();
        let me = by.signer();
        if head.device(me).is_none() {
            return Err(CannotLock::OtherSigner);
        }
        let mut next = Roster {
            before: head.name(),
            number: head.number() + 1,
            past: Past::default(),
            ..head.roster.clone()
        };
        let mut new_main = !self.has_main_key();
        let mut new_words = None;
        match edit {
            Edit::Add(kind, new) => {
                self.add(&mut next, &mut own, me, kind, new)?;
                if self.chain.past().former.iter().any(|(_, m)| m.id == new.id) {
                    return Err(CannotLock::FormerId);
                }
            }
            Edit::Replace(new) => {
                self.add(&mut next, &mut own, me, Kind::Machine, new)?;
                if self.history_of(&new.id).is_empty() {
                    return Err(CannotLock::NotInList);
                }
            }
            Edit::Remove { signers, words } => {
                if signers.contains(&me) {
                    return Err(CannotLock::OtherSigner);
                }
                let is_member = |signer| head.roster.everybody().any(|m| m.device.signer == signer);
                if signers.is_empty() || !signers.iter().all(|gone| is_member(*gone)) {
                    return Err(CannotLock::NotInList);
                }
                if words.is_none() && signers.contains(&next.words_by) {
                    return Err(CannotLock::WordsNeeded);
                }
                next.devices.retain(|m| !signers.contains(&m.device.signer));
                next.machines
                    .retain(|m| !signers.contains(&m.device.signer));
                new_main |= next.devices.len() < head.devices().len();
                new_words = words;
            }
            Edit::NewMain => new_main = true,
            Edit::NewWords(words) => new_words = Some(words),
            Edit::Refresh => {}
        }
        if let Some(words) = new_words {
            if words.public() == next.words {
                return Err(CannotLock::OtherWords);
            }
            (next.words, next.words_by) = (words.public(), me);
            new_main = true;
        }
        if new_main {
            next.main = own.keep(MainKey::after(next.main.epoch));
        }
        let mut past = self.chain.past().clone();
        past.step(&head.roster, &next);
        let change = own.lock(&next, &past, by, new_words)?;
        // The same check as for everybody who gets it.
        let mut chain = self.chain.clone();
        let checked = chain.append(change.link().clone());
        checked.map_err(|_| CannotLock::BadChange)?;
        Ok(change)
    }

    fn add(
        &self,
        next: &mut Roster,
        own: &mut Private,
        by: Signer,
        kind: Kind,
        new: &Known,
    ) -> Result<(), CannotLock> {
        if self.chain.knows_signer(new.device.signer) || next.everybody().any(|m| m.id == new.id) {
            return Err(CannotLock::AlreadyKnown);
        }
        let people = match kind {
            Kind::Device => &mut next.devices,
            Kind::Machine => &mut next.machines,
        };
        if people.len() == MOST_MEMBERS {
            return Err(CannotLock::TooLarge);
        }
        people.push(own.member(new, by));
        Ok(())
    }

    /// All links, for a server that came back from a backup.
    pub fn links(&self) -> Vec<&[u8]> {
        let links = self.chain.links().iter();
        links.map(|link| link.to_bytes()).collect()
    }

    /// Says to the other devices which list this one has. It stays true only as
    /// long as nobody sets this device or machine back to an old backup.
    pub fn confirm(&self, own: &Id, signing: &SigningKey) -> Vec<u8> {
        let content = Writer::with_space(ID + 40)
            .id(own)
            .add(&self.number().to_be_bytes())
            .add(&self.members().name().to_bytes())
            .finish_public();
        Writer::with_space(65 + content.len())
            .add(&[VERSION])
            .add(&signing.sign(CONFIRMED, &content).to_bytes())
            .add(&content)
            .finish_public()
    }

    pub fn check_confirmation(&self, bytes: &[u8]) -> Result<(Id, Agreement), Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let signature = Signature::from_bytes(reader.array()?);
        let content = reader.rest();
        let id = reader.id()?;
        let mut members = self.members().roster.everybody();
        let who = members.find(|m| m.id == id).ok_or(Refused::UnknownDevice)?;
        who.device.signer.check(CONFIRMED, content, &signature)?;
        let number = u64::from_be_bytes(reader.array()?);
        let name = MembersName::read(&mut reader)?;
        reader.end()?;
        let agreement = if name == self.members().name() {
            Agreement::Same
        } else if self.knows(name) {
            Agreement::Behind
        } else if number > self.number() {
            Agreement::Ahead
        } else {
            Agreement::Different
        };
        Ok((id, agreement))
    }

    /// To save it where only this program can read it (decision 0031).
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        let private = self.private.as_ref().map_or(Zeroizing::default(), |own| {
            let mut names = own.names.values().collect::<Vec<_>>();
            names.sort_unstable_by_key(|named| named.salt);
            let mut keys = own.keys.iter().collect::<Vec<_>>();
            keys.sort_unstable_by_key(|(name, _)| name.to_bytes());
            write_private(&names, &keys)
        });
        let links = self.chain.links();
        let space = links.iter().map(|link| 4 + link.to_bytes().len());
        let out = Writer::with_space(6 + space.sum::<usize>() + private.len()).add(&[VERSION]);
        self.chain
            .write(out, links.len())
            .add(&[u8::from(self.private.is_some())])
            .add(&private)
            .finish()
    }

    /// Only for what this device saved itself. The names and keys are not
    /// checked again.
    pub fn from_own_database(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let chain = Chain::read(Chain::read_links(&mut reader)?)?;
        let private = match reader.array()? {
            [0] => None,
            [1] => {
                let (names, keys) = read_private(&mut reader, usize::MAX)?;
                Some(Private {
                    names: names.into_iter().map(|n| (n.hash(), n)).collect(),
                    keys: keys
                        .into_iter()
                        .map(|(name, lock)| (name, Arc::new(MainKey::new(name.epoch(), lock))))
                        .collect(),
                })
            }
            _ => return Err(Refused::NotReadable),
        };
        reader.end()?;
        Ok(Self { chain, private })
    }
}

impl Named {
    fn hash(&self) -> [u8; 32] {
        hash(NAME, &[&self.salt, self.name.as_str().as_bytes()].concat())
    }
}

impl Private {
    fn start(
        mut self,
        old: Option<&Chain>,
        this: &Known,
        by: &SigningKey,
        words: &RecoveryKey,
    ) -> Result<Change, CannotLock> {
        let signer = by.signer();
        if this.device.signer != signer {
            return Err(CannotLock::OtherSigner);
        }
        let epoch = old.map_or(0, |old| old.head().main().epoch);
        let mut first = Roster {
            before: MembersName::FIRST,
            number: 1,
            main: self.keep(MainKey::after(epoch)),
            words: words.public(),
            words_by: signer,
            devices: vec![self.member(this, signer)],
            machines: Vec::new(),
            past: Past::default(),
        };
        if let Some(old) = old {
            let mut past = old.past().clone();
            past.step(&old.head().roster, &first);
            first.past = past.shared();
        }
        self.lock(&first, &first.past, by, Some(words))
    }

    /// Somebody new, with a salt for the name.
    fn member(&mut self, new: &Known, added_by: Signer) -> Member {
        let named = Named {
            salt: *random(),
            name: new.name.clone(),
        };
        let name = named.hash();
        self.names.insert(name, named);
        Member {
            id: new.id.clone(),
            device: new.device,
            added_by,
            name,
        }
    }

    fn keep(&mut self, main: MainKey) -> MainPublic {
        let public = main.public();
        self.keys.insert(public.name(), Arc::new(main));
        public
    }

    /// The names and older main keys that belong into the copy, and that this
    /// device has.
    fn shared<'a>(&'a self, roster: &Roster, past: &Past) -> Shared<'a> {
        let past = past.shared();
        let former = past.former.iter().map(|(_, m)| m);
        let names = roster.everybody().chain(former);
        (
            names.filter_map(|m| self.names.get(&m.name)).collect(),
            past.keys
                .iter()
                .filter_map(|name| self.keys.get_key_value(name))
                .collect(),
        )
    }

    fn lock(
        &self,
        roster: &Roster,
        past: &Past,
        by: &SigningKey,
        words: Option<&RecoveryKey>,
    ) -> Result<Change, CannotLock> {
        let main = &self.keys[&roster.main.name()];
        let (names, keys) = self.shared(roster, past);
        let copy = lock_shared(
            &copy_key(main),
            COPY.as_str().as_bytes(),
            &write_private(&names, &keys),
        )?;
        Change::lock(roster, main, copy, by, words)
    }

    /// Takes the letter and the copy of the newest link. The second answer is
    /// [`Followed::refresh`].
    fn take(&mut self, keys: &DeviceKeys, chain: &Chain, server: &ServerView<'_>) -> (Parts, bool) {
        let head = chain.head();
        let bad = (Parts::BadFrom(head.signer()), true);
        // What is not the part that the link names comes from the server alone.
        let missing = (Parts::Missing, false);
        if !self.keys.contains_key(&head.main().name()) {
            let is_mine = |letter: &&[u8]| head.is_letter_for(keys.signing.signer(), letter);
            let Some(letter) = server.letter.filter(is_mine) else {
                return missing;
            };
            let Ok(main) = open_main(&keys.lock, head, letter) else {
                return bad;
            };
            self.keep(main);
        }
        let Some(copy) = server.copy.filter(|copy| head.is_copy(copy)) else {
            return missing;
        };
        let complete = self.take_copy(chain, copy);
        complete.map_or(bad, |complete| (Parts::Good, !complete))
    }

    /// The present main key is there already. `false` means that this device
    /// knows more than the copy.
    fn take_copy(&mut self, chain: &Chain, copy: &[u8]) -> Result<bool, Refused> {
        let (head, past) = (chain.head(), chain.past());
        let main = &self.keys[&head.main().name()];
        let plain = open_shared(&copy_key(main), COPY.as_str().as_bytes(), copy)?;
        let mut reader = Reader::new(&plain);
        let (names, keys) = read_private(&mut reader, 2 * (SHARED + MOST_MEMBERS))?;
        reader.end()?;

        let former = past.former.iter().map(|(_, m)| m);
        let everybody = head.roster.everybody().chain(former);
        let named = everybody.map(|m| m.name).collect::<HashSet<_>>();
        let older = past.keys.iter().collect::<HashSet<_>>();
        let (mut good_names, mut good_keys) = (HashSet::new(), HashSet::new());
        for new in names {
            let hash = new.hash();
            if named.contains(&hash) {
                good_names.insert(new.salt);
                self.names.insert(hash, new);
            }
        }
        for (name, lock) in keys.into_iter().filter(|(name, _)| older.contains(name)) {
            let key = MainKey::new(name.epoch(), lock);
            // To compare is much faster than to calculate the name.
            let good = match self.keys.get(&name) {
                Some(own) => **own == key,
                None => key.public().name() == name,
            };
            if good {
                self.keys.entry(name).or_insert_with(|| Arc::new(key));
                good_keys.insert(name);
            }
        }
        let (names, keys) = self.shared(&head.roster, past);
        Ok(names.iter().all(|named| good_names.contains(&named.salt))
            && keys.iter().all(|(name, _)| good_keys.contains(*name)))
    }
}

type Shared<'a> = (Vec<&'a Named>, Vec<(&'a KeyName, &'a Arc<MainKey>)>);

fn copy_key(main: &MainKey) -> Zeroizing<[u8; 32]> {
    derive(main.lock().to_secret_bytes().as_slice(), COPY)
}

pub(crate) fn open_main(key: &LockKey, head: &Members, letter: &[u8]) -> Result<MainKey, Refused> {
    let plain = key.open(LETTER, letter)?;
    let mut reader = Reader::new(&plain);
    let lock = LockKey::from_secret_bytes(&*reader.secret()?);
    reader.end()?;
    let main = MainKey::new(head.main().epoch, lock);
    (main.public() == head.main())
        .then_some(main)
        .ok_or(Refused::OtherKey)
}

fn write_private(names: &[&Named], keys: &[(&KeyName, &Arc<MainKey>)]) -> Zeroizing<Vec<u8>> {
    let space = names.iter().map(|named| 18 + named.name.as_str().len());
    let out = Writer::with_space(8 + space.sum::<usize>() + 56 * keys.len());
    let out = write_many(out, names, |out, named| {
        out.add(&named.salt).name(&named.name)
    });
    let out = write_many(out, keys, |out, (name, key)| {
        out.add(&name.to_bytes())
            .add(key.lock().to_secret_bytes().as_slice())
    });
    out.finish()
}

type Contents = (Vec<Named>, Vec<(KeyName, LockKey)>);

fn read_private(reader: &mut Reader<'_>, most: usize) -> Result<Contents, Refused> {
    let names = read_many(reader, most, |reader| {
        Ok(Named {
            salt: reader.array()?,
            name: reader.name()?,
        })
    })?;
    let keys = read_many(reader, most, |reader| {
        let name = KeyName::read(reader)?;
        Ok((name, LockKey::from_secret_bytes(&*reader.secret()?)))
    })?;
    Ok((names, keys))
}
