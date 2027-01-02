//! The list of devices, as one device or machine knows it.
//!
//! **A device believes only the signed chain ([`crate::members`]) and what it
//! knew before.** The chain names every member and every main key. The private
//! copy only fills in what the chain names: the text of a name, and older main
//! keys. A name or key that does not fit is not taken, and nothing from outside
//! takes away what a device has. The only moments in which a device believes
//! more are those in which the user says so: pairing, and the 24 words.
//!
//! A machine needs nothing private. So it only follows the chain, and it never
//! learns a name or a main key.
//!
//! **Whoever is not in the own list stops.** When a device or machine is removed,
//! its list takes the link that says so, and none after it. Such a closed list
//! opens no command, makes no change, and locks nothing. It still opens
//! everything that it opened before.
//!
//! What an app does besides:
//! - It saves the list after each [`follow`](DeviceList::follow), and also the
//!   number of the last link that it showed. So the user sees every change
//!   ([`DeviceList::changes_since`]), also after a crash.
//! - When the user removes a device, it asks about everybody in
//!   [`added_by`](DeviceList::added_by), and once more after each new link.
//! - It keeps the old list when the device is paired again or starts again, and
//!   gives it to the new one. Then nothing is lost that this device could open.
//! - A name belongs to a member for ever. For another name, pair it again.
//! - A phone removes nobody. So when it pairs something again, the one from before
//!   stays in the list until a computer removes it. The app says so.
//! - On a phone, the user cannot choose to add a computer ([`Kind::may_add`]). The app
//!   says what helps: a computer in the list, or the 24 words on the new one.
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
//! | 4 + 103 | its length, and the letter for the 24 words. Without a letter, 4 zeros |
//!
//! The hash of a name in the chain is the SHA-256 of a label, the salt and the
//! name. Without the salt, the server could try out names until one fits.
//!
//! What a device saves ([`DeviceList::to_secret_bytes`]) is version (1), all
//! links (number of links (4), and each with its length (4)), and 0 for a
//! machine. For a device it is 1, and then names, keys and the letter as in the
//! copy.
//!
//! The letter for the words is in the copy because a phone must not change it
//! ([`crate::members`]), and still sends all parts with its link. So the server
//! always has it, also after a backup. A device compares it with its hash in the
//! chain. It cannot open it, but it knows the main key that is in it.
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
    keys::{
        DeviceId, DeviceKeys, KeyName, LockKey, MOST_EPOCHS, MainKey, MainPublic, Signer,
        SigningKey,
    },
    lock::{derive, hash, lock_shared, open_shared},
    members::{
        Chain, Change, LETTER, LetIn, MOST_LINKS, MOST_MEMBERS, Member, Members, MembersName, Past,
        Roster, SHARED, ServerView, read_many, write_many,
    },
    name::Name,
    recovery::RecoveryKey,
    sign::{Label, Signature},
};

const COPY: Label = Label::new("essorun/list-copy/1");
const NAME: Label = Label::new("essorun/member-name/1");
const CONFIRMED: Label = Label::new("essorun/list-confirmed/1");

/// What somebody in the list is. The user chooses it at the pairing, both sides
/// agree on it, and it stays the same in the whole chain. Only a new start can say
/// something else about the same keys. There is no other proof of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// It runs agents, and never gets the main key.
    Machine = 1,
    /// A device with the Mac app or the command-line tool. It may change everything.
    Computer = 2,
    /// A device with the app for phones. It takes nothing away: see
    /// [`members`](crate::members).
    Phone = 3,
}

/// The file in which a computer keeps its keys, in the private folder of Essorun.
/// A daemon that finds it there runs on one of the user's computers.
pub const COMPUTER_KEYS: &str = "computer.locked";

impl Kind {
    /// Devices get the main key, and give orders.
    pub fn is_device(self) -> bool {
        self != Self::Machine
    }

    /// The app asks this before the user chooses what to add. So nobody compares
    /// words for a pairing that cannot work.
    pub fn may_add(self, new: Self) -> bool {
        match self {
            Self::Machine => false,
            Self::Computer => true,
            Self::Phone => new != Self::Computer,
        }
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        match reader.array()? {
            [1] => Ok(Self::Machine),
            [2] => Ok(Self::Computer),
            [3] => Ok(Self::Phone),
            _ => Err(Refused::NotReadable),
        }
    }
}

/// A device or a machine with its name. Somebody new makes a new id and new keys
/// for each pairing, because the ones that were in the list once never come back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub id: Id,
    pub device: DeviceId,
    /// Only a device gets the main key.
    pub kind: Kind,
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

/// What only devices know. Nothing in it is ever taken away.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Private {
    /// By the hash that the chain has.
    names: HashMap<[u8; 32], Named>,
    keys: HashMap<KeyName, Arc<MainKey>>,
    /// The newest letter for the 24 words that this device got. A phone sends it
    /// again with each link.
    for_words: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Named {
    salt: [u8; 16],
    name: Name,
}

/// The way to the newest list.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct Followed {
    /// Save it before you do anything with it. Then show the user what is new:
    /// [`DeviceList::changes_since`].
    pub list: DeviceList,
    /// This device or machine was removed by this one. The list is closed now, see
    /// above. Save it all the same. To come back, pair again.
    pub removed_by: Option<Signer>,
    /// Somebody used the 24 words. Show the user each one that is new. The
    /// server keeps only the last ones.
    pub let_ins: Vec<LetIn>,
    pub parts: Parts,
    /// This device knows more than the copy, or the copy is bad. So the 24
    /// words and the other devices miss something. Make an [`Edit::Refresh`]. A
    /// phone that gets [`CannotLock::PartMissing`] leaves it to a computer.
    pub refresh: bool,
}

/// One link, for the user.
#[derive(Debug, PartialEq, Eq)]
pub struct ListChanges {
    /// The number of the link.
    pub number: u64,
    pub by: Known,
    pub added: Vec<Known>,
    pub removed: Vec<Known>,
    pub new_main: bool,
    pub new_words: bool,
}

/// Did a device get its letter and the copy? The new list counts in any case,
/// and a computer can make changes with it. A computer without the present main
/// key ([`DeviceList::has_main_key`]) makes a new one with its next change. A phone
/// cannot, so it waits ([`CannotLock::PartMissing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parts {
    /// Yes, or it needs nothing.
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
    /// to it. Pair it again. A phone cannot do this for a computer: see
    /// [`DeviceList::follow`].
    Different,
}

/// One change of the list.
#[derive(Debug)]
pub enum Edit<'a> {
    /// Somebody who is paired again is somebody new. Remove the old one too. A
    /// phone adds no computer.
    Add(&'a Known),
    /// Any number of devices and machines in one step. See also
    /// [`DeviceList::added_by`]. New words are needed when one of them set the
    /// present ones. Not for a phone.
    Remove {
        signers: &'a [Signer],
        words: Option<&'a RecoveryKey>,
    },
    /// Not for a phone.
    NewMain,
    /// The user has to write them down before the change is sent. Not for a phone.
    NewWords(&'a RecoveryKey),
    /// Writes the copy and all letters again. A phone keeps the letter for the words.
    Refresh,
}

impl Chain {
    pub(crate) fn check_confirmation(&self, bytes: &[u8]) -> Result<(Id, Agreement), Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let signature = Signature::from_bytes(reader.array()?);
        let content = reader.rest();
        let id = reader.id()?;
        let mut members = self.head().roster.everybody();
        let who = members.find(|m| m.id == id).ok_or(Refused::UnknownDevice)?;
        who.device.signer.check(CONFIRMED, content, &signature)?;
        let number = u64::from_be_bytes(reader.array()?);
        let name = MembersName::read(&mut reader)?;
        reader.end()?;
        let agreement = if name == self.head().name() {
            Agreement::Same
        } else if self.knows(name) {
            Agreement::Behind
        } else if number > self.head().number() {
            Agreement::Ahead
        } else {
            Agreement::Different
        };
        Ok((id, agreement))
    }
}

impl DeviceList {
    pub fn members(&self) -> &Members {
        self.chain.head()
    }

    pub fn number(&self) -> u64 {
        self.members().number()
    }

    /// Keep a computer's private history alongside a list recovered with words.
    /// The recovered chain and its current recovery letter stay authoritative.
    pub fn keep_local_history(&mut self, saved: &Self) {
        if let (Some(private), Some(old)) = (&mut self.private, &saved.private) {
            for (name, key) in &old.keys {
                private.keys.entry(*name).or_insert_with(|| key.clone());
            }
            for (hash, name) in &old.names {
                private.names.entry(*hash).or_insert_with(|| name.clone());
            }
        }
    }

    /// Would a start from this chain pass on every main key saved locally?
    pub fn keeps_start_history(&self, saved: &Self) -> bool {
        let Some(old) = &saved.private else {
            return true;
        };
        let mut past = self.chain.past().clone();
        past.keys.push(self.main().name());
        let keys = past.shared().keys;
        old.keys.keys().all(|key| keys.contains(key))
    }

    pub fn main(&self) -> MainPublic {
        self.members().main()
    }

    /// Always `false` for a machine.
    pub fn has_main_key(&self) -> bool {
        self.main_for(self.main().name()).is_some()
    }

    /// Has this device every main key that the chain names, and does a new start
    /// or a new device get all of it? When not, something in old sessions may not
    /// open. This stays so when a device in the wrong hands made a main key and
    /// gave it to nobody, or when it made very many (see
    /// [`SHARED`](crate::members::SHARED)). Always `false` for a machine, and for
    /// a device that was removed: there is a new main key since then.
    pub fn is_complete(&self) -> bool {
        let past = self.chain.past();
        let mut older = past.keys.iter();
        self.has_main_key()
            && past.is_all_shared()
            && older.all(|key| self.main_for(*key).is_some())
    }

    pub(crate) fn main_for(&self, name: KeyName) -> Option<&MainKey> {
        self.private.as_ref()?.keys.get(&name).map(Arc::as_ref)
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
            kind: member.kind,
            name: self.name_of(member),
        }
    }

    /// Everybody in the list who is there because of this device: those that it
    /// added, and those that they added. When a device was in the wrong hands,
    /// ask the user about each of them.
    pub fn added_by(&self, device: Signer) -> Vec<&Arc<Member>> {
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

    /// The signer of a machine that is there now.
    pub fn present_signer(&self, machine: &Id) -> Option<Signer> {
        self.members().machine(machine).map(|m| m.device.signer)
    }

    /// A machine that is not there any more. Say so next to its sessions, and
    /// which device added it. Whoever has its keys can still write there, together
    /// with the server, and nobody sees when it was written.
    pub fn removed_machine(&self, machine: &Id) -> Option<&Arc<Member>> {
        self.former_machines().find(|m| m.id == *machine)
    }

    pub fn former_machines(&self) -> impl Iterator<Item = &Arc<Member>> {
        self.chain
            .past()
            .former
            .iter()
            .filter(|m| m.kind == Kind::Machine)
    }

    pub fn adder_name(&self, member: &Member) -> Option<Name> {
        self.members()
            .roster
            .everybody()
            .chain(&self.chain.past().former)
            .find(|other| other.device.signer == member.added_by)
            .map(|other| self.name_of(other))
    }

    /// The only signer that this machine ever had.
    pub(crate) fn signer_of(&self, machine: &Id) -> Option<Signer> {
        let removed = || self.removed_machine(machine).map(|m| m.device.signer);
        self.present_signer(machine).or_else(removed)
    }

    /// The first change of all, for the server. When the server has it, continue
    /// with [`started`](Self::started).
    pub fn start(this: &Known, by: &SigningKey, words: &RecoveryKey) -> Result<Change, CannotLock> {
        Private::default().start(None, this, by, words)
    }

    /// A new chain with everything that this device knows. The other devices
    /// and the machines are paired again.
    ///
    /// It also works on a device that was removed. The user must allow it on the
    /// machine of the server ([`ServerState::start`]). `this` is the same device
    /// as before, or has a new id and new keys. The words are new ones, or old
    /// ones that this device set itself. Somebody else may know all others. So
    /// after [`restore`](crate::members::ServerState::restore) with the 24 words,
    /// there are always new ones.
    ///
    /// **Take a computer when there is one.** A phone that started again cannot add
    /// the good computers. Without one, the user types the words on a new computer
    /// and starts again there. The phone starts again only when the user has no
    /// computer, for example to get new words.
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
        let link = start.link();
        let this = link.device(keys.signing.signer()).ok_or(Refused::Removed)?;
        Self::join(this.kind, link.name(), old, keys, server)
    }

    /// For somebody who knows the name of one link from somebody that it trusts.
    /// The server shows all links from the first one on. `old` is the list from
    /// before, when this device is paired again. It gives its names and main keys,
    /// and nothing else of it counts. What the new chain does not name stays on
    /// this device.
    pub(crate) fn join(
        kind: Kind,
        trusted: MembersName,
        old: Option<&Self>,
        keys: &DeviceKeys,
        server: &ServerView<'_>,
    ) -> Result<Followed, Refused> {
        let chain = Chain::read(server.links.iter().copied())?;
        if !chain.knows(trusted) {
            return Err(Refused::OtherMembers);
        }
        let private = old.and_then(|old| old.private.clone());
        let list = Self {
            chain,
            private: kind.is_device().then(|| private.unwrap_or_default()),
        };
        match list.find(keys.id()) {
            // Whoever added this one said something else about it.
            Some(me) if me.kind != kind => Err(Refused::OtherKind),
            Some(_) => Ok(list.arrive(true, keys, server)),
            None => Err(Refused::Removed),
        }
    }

    fn find(&self, me: DeviceId) -> Option<&Arc<Member>> {
        let mut everybody = self.members().roster.everybody();
        everybody.find(|m| m.device == me)
    }

    /// Goes to the newest list of the server. This is the only way to a newer
    /// list, also after an own change. `own` is the last change that this device
    /// made and saved, when it still has one.
    ///
    /// - [`Refused::Older`]: the server came back from a backup. Give it the
    ///   [`links`](Self::links) that it lacks, and then a new change.
    /// - [`Refused::OtherMembers`]: the server shows something that does not
    ///   follow from the list of this device. Show the user the list of the server
    ///   before you pair it again. Until then a machine takes no command, also
    ///   after a restart. The list does not remember this, so the daemon saves it.
    ///   After a backup, a phone may have made the first change. It cannot pair a
    ///   computer again. Then [start again](Self::start_again) with the computer
    ///   that knows most. It loses nothing.
    pub fn follow(
        &self,
        keys: &DeviceKeys,
        server: &ServerView<'_>,
        own: Option<&Change>,
    ) -> Result<Followed, Refused> {
        let newest = server.newest()?;
        if newest != self.members().name() && self.knows(newest) {
            return Err(Refused::Older);
        }
        let (mut next, me) = (self.clone(), keys.id());
        for link in &server.links {
            if next.find(me).is_none() {
                break;
            }
            next.chain.take(link)?;
        }
        // Whoever made a main key never loses it, also when the next link came
        // before this device could ask for its letter.
        let own = own.filter(|own| next.knows(own.link().name()));
        if let (Some(private), Some(own)) = (&mut next.private, own)
            && let Some(letter) = own.letter_for(me.signer)
            && let Ok(main) = open_main(&keys.lock, own.link(), letter)
        {
            private.keep(main);
        }
        let there = next.find(me).is_some();
        Ok(next.arrive(there, keys, server))
    }

    fn arrive(mut self, there: bool, keys: &DeviceKeys, server: &ServerView<'_>) -> Followed {
        let (mut parts, mut refresh) = (Parts::Good, false);
        if let Some(own) = &mut self.private
            && there
        {
            (parts, refresh) = own.take(keys, &self.chain, server);
        }
        let let_ins = server.let_ins.iter();
        // One that is not good comes from the server alone.
        let let_ins = let_ins.filter_map(|bytes| LetIn::open(&self.chain, bytes).ok());
        Followed {
            removed_by: (!there).then(|| self.members().signer()),
            let_ins: let_ins.collect(),
            list: self,
            parts,
            refresh,
        }
    }

    /// One for each link after this number, oldest first. Show them to the user,
    /// and save the last number after that. After a pairing and after a new start,
    /// begin with the number of the first list, because each chain has its own.
    pub fn changes_since(&self, number: u64) -> Vec<ListChanges> {
        let links = self.chain.links();
        let known = usize::try_from(number).unwrap_or(usize::MAX);
        let links = links[known.clamp(1, links.len()) - 1..].windows(2);
        links.map(|pair| self.changes(&pair[0], &pair[1])).collect()
    }

    fn changes(&self, old: &Members, new: &Members) -> ListChanges {
        let by = old.device(new.signer()).expect("the chain is checked");
        let [removed, added] = old
            .roster
            .compare(&new.roster)
            .map(|people| people.into_iter().map(|m| self.known(m)).collect());
        ListChanges {
            number: new.number(),
            by: self.known(by),
            added,
            removed,
            new_main: new.main() != old.main(),
            new_words: new.roster.words != old.roster.words,
        }
    }

    /// Everything that the words opened. `copy` belongs to the newest link. When
    /// it is bad, the list says that it is not complete.
    pub(crate) fn recover(chain: Chain, main: MainKey, copy: &[u8]) -> Self {
        let mut private = Private::default();
        private.keep(main);
        let _ = private.take_copy(&chain, copy);
        let private = Some(private);
        Self { chain, private }
    }

    /// Makes the next link. It counts when the server took it: send it, and then
    /// [`follow`](Self::follow) it.
    pub fn change(&self, by: &SigningKey, edit: Edit<'_>) -> Result<Change, CannotLock> {
        let mut own = self.private.clone().ok_or(CannotLock::OtherKind)?;
        let head = self.members();
        let me = by.signer();
        let this = head.device(me).ok_or(CannotLock::OtherSigner)?;
        let is_phone = this.kind == Kind::Phone;
        let needs_a_computer = match &edit {
            Edit::Add(new) => !this.kind.may_add(new.kind),
            Edit::Remove { .. } | Edit::NewMain | Edit::NewWords(_) => true,
            Edit::Refresh => false,
        };
        if is_phone && needs_a_computer {
            return Err(CannotLock::NeedsComputer);
        }
        if is_phone && !(self.has_main_key() && head.is_letter_for_words(&own.for_words)) {
            return Err(CannotLock::PartMissing);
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
            Edit::Add(new) => {
                if !self.chain.is_new(&new.id, new.device.signer) {
                    return Err(CannotLock::AlreadyKnown);
                }
                let people = match new.kind.is_device() {
                    true => &mut next.devices,
                    false => &mut next.machines,
                };
                if people.len() == MOST_MEMBERS {
                    return Err(CannotLock::TooLarge);
                }
                people.push(own.member(new, me));
            }
            Edit::Remove { signers, words } => {
                if signers.contains(&me) {
                    return Err(CannotLock::Itself);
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
            if self.chain.knows_signer(words.public().signer) {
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
        if !is_phone {
            own.write_for_words(&next)?;
        }
        let change = own.lock(&next, &past, by, new_words)?;
        // The same check as for everybody who gets it.
        let checked = self.chain.clone().add(change.link().to_bytes());
        checked.map(|()| change).map_err(|_| CannotLock::BadChange)
    }

    /// The next links after this number, for a server that came back from a
    /// backup ([`ServerState::catch_up`](crate::members::ServerState::catch_up)).
    /// These are as many as one call takes. `number` is the one of its newest
    /// link.
    pub fn links(&self, number: u64) -> Vec<&[u8]> {
        let known = usize::try_from(number).unwrap_or(usize::MAX);
        let links = self.chain.links().iter().skip(known).take(MOST_LINKS);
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
        self.chain.check_confirmation(bytes)
    }

    /// To save it where only this program can read it (decision 0031).
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        let private = self.private.as_ref().map_or(Zeroizing::default(), |own| {
            let mut names = own.names.values().collect::<Vec<_>>();
            names.sort_unstable_by_key(|named| named.salt);
            let mut keys = own.keys.iter().collect::<Vec<_>>();
            keys.sort_unstable_by_key(|(name, _)| name.to_bytes());
            write_private(&names, &keys, &own.for_words)
        });
        let links = self.chain.links();
        let space = links.iter().map(|link| 4 + link.to_bytes().len());
        let out = Writer::with_space(6 + space.sum::<usize>() + private.len()).add(&[VERSION]);
        self.chain
            .write(out)
            .add(&[u8::from(self.private.is_some())])
            .add(&private)
            .finish()
    }

    /// Only for what this device saved itself. The names and keys are not
    /// checked again.
    pub fn from_own_database(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let chain = Chain::read_from(&mut reader)?;
        let private = match reader.array()? {
            [0] => None,
            [1] => {
                let (names, keys, for_words) = read_private(&mut reader, usize::MAX)?;
                Some(Private {
                    names: names.into_iter().map(|n| (n.hash(), n)).collect(),
                    keys: keys
                        .into_iter()
                        .map(|(name, lock)| (name, Arc::new(MainKey::new(name.epoch(), lock))))
                        .collect(),
                    for_words,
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
        if !this.kind.is_device() {
            return Err(CannotLock::OtherKind);
        }
        if let Some(old) = old {
            if !old.can_start(&this.id, signer) {
                return Err(CannotLock::AlreadyKnown);
            }
            // Of all words of the old chain, only the last ones that this device
            // set itself.
            let mut newest = old.links().iter().rev().map(|link| &link.roster);
            let own = newest.find(|old| old.words_by == signer);
            let is_own = own.is_some_and(|own| own.words == words.public());
            if old.knows_signer(words.public().signer) && !is_own {
                return Err(CannotLock::WordsNeeded);
            }
        }
        // Names of keys have no order, so a number that is too large begins again.
        let epoch = old.map_or(0, |old| old.head().main().epoch);
        let epoch = if epoch < MOST_EPOCHS { epoch } else { 0 };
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
        self.write_for_words(&first)?;
        let change = self.lock(&first, &first.past, by, Some(words))?;
        let checked = Chain::read([change.link().to_bytes()]);
        checked.map(|_| change).map_err(|_| CannotLock::BadChange)
    }

    /// Somebody new, with a salt for the name.
    fn member(&mut self, new: &Known, added_by: Signer) -> Arc<Member> {
        let named = Named {
            salt: *random(),
            name: new.name.clone(),
        };
        let name = named.hash();
        self.names.insert(name, named);
        Arc::new(Member {
            kind: new.kind,
            id: new.id.clone(),
            device: new.device,
            added_by,
            name,
        })
    }

    fn keep(&mut self, main: MainKey) -> MainPublic {
        let public = main.public();
        self.keys.insert(public.name(), Arc::new(main));
        public
    }

    /// The main key of this new link, for the 24 words.
    fn write_for_words(&mut self, roster: &Roster) -> Result<(), CannotLock> {
        let main = &self.keys[&roster.main.name()];
        self.for_words = Change::letter(main, roster.words.receiver)?;
        Ok(())
    }

    /// The names and older main keys that belong into the copy, and that this
    /// device has.
    fn shared<'a>(&'a self, roster: &Roster, past: &Past) -> Shared<'a> {
        let past = past.shared();
        let names = roster.everybody().chain(&past.former);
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
            &write_private(&names, &keys, &self.for_words),
        )?;
        Change::lock(roster, main, copy, self.for_words.clone(), by, words)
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
        let (names, keys, for_words) = read_private(&mut reader, 2 * (SHARED + MOST_MEMBERS))?;
        reader.end()?;
        let has_for_words = head.is_letter_for_words(&for_words);
        if has_for_words {
            self.for_words = for_words;
        }

        let everybody = head.roster.everybody().chain(&past.former);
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
        Ok(has_for_words
            && names.iter().all(|named| good_names.contains(&named.salt))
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

fn write_private(
    names: &[&Named],
    keys: &[(&KeyName, &Arc<MainKey>)],
    for_words: &[u8],
) -> Zeroizing<Vec<u8>> {
    let space = names.iter().map(|named| 18 + named.name.as_str().len());
    let space = 12 + space.sum::<usize>() + 56 * keys.len() + for_words.len();
    let out = Writer::with_space(space);
    let out = write_many(out, names, |out, named| {
        out.add(&named.salt).name(&named.name)
    });
    let out = write_many(out, keys, |out, (name, key)| {
        out.add(&name.to_bytes())
            .add(key.lock().to_secret_bytes().as_slice())
    });
    out.part(for_words).finish()
}

type Contents = (Vec<Named>, Vec<(KeyName, LockKey)>, Vec<u8>);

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
    Ok((names, keys, reader.part()?.to_vec()))
}
