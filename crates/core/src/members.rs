//! The signed part of a device list. The server stores each change atomically.
//!
//! Check every signed link from a saved head. A number is only a counter.
//! Keep the links for clients that were offline. A client only needs its letter
//! for the final link. A missing link means the client must ask for it or pair
//! again. It must never accept a branch that does not contain its saved head.

use std::collections::HashSet;

use crate::{
    CannotLock, Refused,
    bytes::{Reader, VERSION, Writer},
    devices::{DeviceList, Kind, MOST_KNOWN, read_number, read_signer},
    id::Id,
    keys::{KeyName, Signer, SigningKey},
    lock::hash,
    recovery::{RecoveryKey, RecoveryPair, backup_name, copy_name},
    sign::{Label, Signature},
};

const MEMBERS: Label = Label::new("essorun/members/1");
const NAME: Label = Label::new("essorun/members-name/1");
const PART: Label = Label::new("essorun/change-part/1");
const LET_IN: Label = Label::new("essorun/let-in/1");
const MOST_CHANGE: usize = 32 * 1024 * 1024;
const MOST_MEMBERS: usize = 256 * 1024;
pub(crate) const MOST_HISTORY: usize = 1_000;

/// The name of one signed link. Names have no order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MembersName([u8; 32]);

impl MembersName {
    pub(crate) const FIRST: Self = Self([0; 32]);

    pub fn to_bytes(self) -> [u8; 32] {
        self.0
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        reader.array().map(Self)
    }
}

/// Somebody who may connect to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: Id,
    pub signer: Signer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role<'a> {
    Device(&'a Id),
    Machine(&'a Id),
    Recovered(&'a Id),
    Words,
}

/// A signed link in the membership chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    pub(crate) origin: Id,
    pub(crate) before: MembersName,
    pub(crate) number: u64,
    pub(crate) main: KeyName,
    pub(crate) recovery: Signer,
    pub(crate) words_by: Signer,
    pub(crate) devices: Vec<Member>,
    pub(crate) machines: Vec<Member>,
    pub(crate) retired: Vec<Signer>,
    pub(crate) device_view: [u8; 32],
    pub(crate) machine_view: [u8; 32],
    pub(crate) copy: [u8; 32],
    pub(crate) backup: [u8; 32],
    pub(crate) letters: Vec<[u8; 32]>,
    by: Signer,
    name: MembersName,
    signed: Vec<u8>,
}

impl Members {
    pub fn name(&self) -> MembersName {
        self.name
    }

    pub fn number(&self) -> u64 {
        self.number
    }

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

    pub fn to_bytes(&self) -> &[u8] {
        &self.signed
    }

    pub(crate) fn signer(&self) -> Signer {
        self.by
    }

    pub(crate) fn view(&self, kind: Kind) -> [u8; 32] {
        match kind {
            Kind::Device => self.device_view,
            Kind::Machine => self.machine_view,
        }
    }

    pub(crate) fn role(&self, signer: &Signer) -> Option<Role<'_>> {
        self.devices
            .iter()
            .find(|m| m.signer == *signer)
            .map(|m| Role::Device(&m.id))
            .or_else(|| {
                self.machines
                    .iter()
                    .find(|m| m.signer == *signer)
                    .map(|m| Role::Machine(&m.id))
            })
            .or_else(|| (self.recovery == *signer).then_some(Role::Words))
    }

    pub(crate) fn is_device(&self, signer: &Signer) -> bool {
        matches!(self.role(signer), Some(Role::Device(_)))
    }

    fn includes_new(&self, new: &Member) -> bool {
        self.role(&new.signer).is_none()
            && !self.retired.contains(&new.signer)
            && self.everybody().all(|member| member.id != new.id)
    }

    fn everybody(&self) -> impl Iterator<Item = &Member> {
        self.devices.iter().chain(&self.machines)
    }

    pub(crate) fn letter_fits(&self, id: &Id, bytes: &[u8]) -> bool {
        self.everybody()
            .position(|member| member.id == *id)
            .is_some_and(|at| part_name(bytes) == self.letters[at])
    }

    /// Reads a locally saved head. Use a checked chain for data from the server.
    pub fn from_own_database(bytes: &[u8]) -> Result<Self, Refused> {
        Self::read(bytes)
    }

    pub(crate) fn read(bytes: &[u8]) -> Result<Self, Refused> {
        if bytes.len() > MOST_MEMBERS {
            return Err(Refused::NotReadable);
        }
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let by = read_signer(&mut reader)?;
        let signature = Signature::from_bytes(reader.array()?);
        let content = reader.rest();
        by.check(MEMBERS, content, &signature)?;
        let mut reader = Reader::new(content);
        let origin = reader.id()?;
        let before = MembersName::read(&mut reader)?;
        let number = read_number(&mut reader)?;
        let main = KeyName::read(&mut reader)?;
        let recovery = read_signer(&mut reader)?;
        let words_by = read_signer(&mut reader)?;
        let read_member = |reader: &mut Reader<'_>| {
            Ok(Member {
                id: reader.id()?,
                signer: read_signer(reader)?,
            })
        };
        let devices = read_many(&mut reader, MOST_KNOWN, read_member)?;
        let machines = read_many(&mut reader, MOST_KNOWN, read_member)?;
        let retired = read_many(&mut reader, MOST_HISTORY, read_signer)?;
        let device_view = reader.array()?;
        let machine_view = reader.array()?;
        let copy = reader.array()?;
        let backup = reader.array()?;
        let letters = (0..devices.len() + machines.len())
            .map(|_| reader.array())
            .collect::<Result<_, _>>()?;
        reader.end()?;
        let members = Self {
            origin,
            before,
            number,
            main,
            recovery,
            words_by,
            devices,
            machines,
            retired,
            device_view,
            machine_view,
            copy,
            backup,
            letters,
            by,
            name: MembersName(hash(NAME, bytes)),
            signed: bytes.to_vec(),
        };
        members.valid().then_some(members).ok_or(Refused::BadChange)
    }

    fn valid(&self) -> bool {
        let count = self.devices.len() + self.machines.len();
        let ids: HashSet<_> = self.everybody().map(|m| &m.id).collect();
        let signers: HashSet<_> = self.everybody().map(|m| m.signer).collect();
        let retired: HashSet<_> = self.retired.iter().copied().collect();
        self.number != 0
            && (self.number == 1) == (self.before == MembersName::FIRST)
            && !self.devices.is_empty()
            && self.is_device(&self.by)
            && self.is_device(&self.words_by)
            && ids.len() == count
            && signers.len() == count
            && retired.len() == self.retired.len()
            && !signers.contains(&self.recovery)
            && retired.is_disjoint(&signers)
    }

    pub(crate) fn follows(&self, old: &Self) -> Result<(), Refused> {
        if self.before != old.name || self.origin != old.origin || self.number != old.number + 1 {
            return Err(Refused::OtherMembers);
        }
        if !old.is_device(&self.by) {
            return Err(Refused::UnknownDevice);
        }
        let gone = |member: &&Member| !self.everybody().any(|m| m == *member);
        let removed_device = old.devices.iter().any(|member| gone(&member));
        let changed_role = old
            .devices
            .iter()
            .any(|member| matches!(self.role(&member.signer), Some(Role::Machine(_))))
            || old
                .machines
                .iter()
                .any(|member| matches!(self.role(&member.signer), Some(Role::Device(_))));
        let words_changed = self.recovery != old.recovery;
        let rotated = self.main != old.main;
        let epoch_ok = if rotated {
            self.main.epoch() == old.main.epoch() + 1
        } else {
            true
        };
        let words_ok = if words_changed {
            self.words_by == self.by
        } else {
            self.words_by == old.words_by
        };
        let retired: HashSet<_> = self.retired.iter().copied().collect();
        let expected: HashSet<_> = old
            .retired
            .iter()
            .copied()
            .chain(old.everybody().filter(gone).map(|m| m.signer))
            .collect();
        (epoch_ok
            && words_ok
            && !changed_role
            && retired == expected
            && (!(removed_device || words_changed) || rotated))
            .then_some(())
            .ok_or(Refused::BadChange)
    }
}

pub(crate) fn read_many<'a, T>(
    reader: &mut Reader<'a>,
    max: usize,
    read: impl Fn(&mut Reader<'a>) -> Result<T, Refused>,
) -> Result<Vec<T>, Refused> {
    let count = usize::from(u16::from_be_bytes(reader.array()?));
    if count > max {
        return Err(Refused::NotReadable);
    }
    (0..count).map(|_| read(reader)).collect()
}

pub(crate) fn part_name(bytes: &[u8]) -> [u8; 32] {
    hash(PART, bytes)
}

/// Untrusted server data. Include all consecutive links after the saved head.
#[derive(Debug, Clone, Copy)]
pub struct ServerView<'a> {
    pub(crate) links: &'a [&'a [u8]],
    pub(crate) head: Option<&'a [u8]>,
    pub(crate) recovered: Option<&'a [u8]>,
}

impl<'a> ServerView<'a> {
    pub fn new(links: &'a [&'a [u8]], recovered: Option<&'a [u8]>) -> Self {
        Self {
            links,
            head: None,
            recovered,
        }
    }
}

/// A view checked against one local head. Show `recovered()` to the user.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedMembers {
    pub(crate) from: MembersName,
    pub(crate) head: Members,
    pub(crate) history: Vec<MembersName>,
    pub(crate) recovered: Option<Member>,
}

impl CheckedMembers {
    pub fn name(&self) -> MembersName {
        self.head.name()
    }

    pub fn recovered(&self) -> Option<&Member> {
        self.recovered.as_ref()
    }

    /// A recovery admission has no authority to change the chain.
    pub fn with_words(&self, words: &RecoveryKey, new: Member) -> Result<Vec<u8>, CannotLock> {
        if words.signer() != self.head.recovery {
            return Err(CannotLock::OtherWords);
        }
        if !self.head.includes_new(&new) {
            return Err(CannotLock::AlreadyKnown);
        }
        let body = Writer::with_space(80)
            .add(&self.name().0)
            .id(&new.id)
            .add(&new.signer.to_bytes())
            .finish_public();
        Ok(Writer::with_space(145)
            .add(&[VERSION])
            .add(&words.signing().sign(LET_IN, &body).to_bytes())
            .add(&body)
            .finish_public())
    }
}

pub(crate) fn read_let_in(head: &Members, bytes: &[u8]) -> Result<Member, Refused> {
    let mut reader = Reader::new(bytes);
    reader.version()?;
    let signature = Signature::from_bytes(reader.array()?);
    let content = reader.rest();
    let mut reader = Reader::new(content);
    let name = MembersName::read(&mut reader)?;
    let new = Member {
        id: reader.id()?,
        signer: read_signer(&mut reader)?,
    };
    reader.end()?;
    if name != head.name() {
        return Err(Refused::OtherMembers);
    }
    head.recovery.check(LET_IN, content, &signature)?;
    head.includes_new(&new)
        .then_some(new)
        .ok_or(Refused::BadChange)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashStatus {
    Accepted,
    Pending,
    Different,
}

/// Everything written in one change, including the letters and recovery copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    members: Members,
    copy: Vec<u8>,
    backup: Option<Vec<u8>>,
    letters: Vec<(Id, Vec<u8>)>,
}

impl Change {
    /// A new chain. The user must authorize resetting an existing server locally.
    pub fn start(
        list: &mut DeviceList,
        by: &SigningKey,
        words: &RecoveryKey,
    ) -> Result<Self, CannotLock> {
        Self::make(list, None, by, Some(words))
    }

    pub fn new(
        list: &mut DeviceList,
        checked: &CheckedMembers,
        by: &SigningKey,
        words: Option<&RecoveryKey>,
    ) -> Result<Self, CannotLock> {
        Self::make(list, Some(checked), by, words)
    }

    fn make(
        list: &mut DeviceList,
        checked: Option<&CheckedMembers>,
        by: &SigningKey,
        words: Option<&RecoveryKey>,
    ) -> Result<Self, CannotLock> {
        let previous = checked.map(|state| &state.head);
        list.check_draft(previous, by)?;
        if words.is_none() && previous.is_none_or(|old| list.recovery() != Some(old.recovery)) {
            return Err(CannotLock::WordsNeeded);
        }
        let copy = list.copy_for_recovery()?;
        let backup = words.map(|words| list.backup(words)).transpose()?;
        let letters = list
            .everybody()
            .map(|known| Ok((known.id.clone(), list.lock(by, known)?)))
            .collect::<Result<Vec<_>, CannotLock>>()?;
        let digest = |kind| list.view_digest(kind);
        let mut body = list.write_members(digest(Kind::Device)?, digest(Kind::Machine)?);
        body = body
            .add(&part_name(&copy))
            .add(&part_name(backup.as_deref().unwrap_or_default()));
        for (_, letter) in &letters {
            body = body.add(&part_name(letter));
        }
        let body = body.finish_public();
        let signed = Writer::with_space(97 + body.len())
            .add(&[VERSION])
            .add(&by.signer().to_bytes())
            .add(&by.sign(MEMBERS, &body).to_bytes())
            .add(&body)
            .finish_public();
        let members = Members::read(&signed).map_err(|_| CannotLock::BadChange)?;
        if let Some(old) = previous {
            members.follows(old).map_err(|_| CannotLock::BadChange)?;
        }
        let change = Self {
            members,
            copy,
            backup,
            letters,
        };
        if change.encoded_len() > MOST_CHANGE {
            return Err(CannotLock::TooLarge);
        }
        list.committed(change.members.clone());
        Ok(change)
    }

    pub fn members(&self) -> &[u8] {
        self.members.to_bytes()
    }

    pub fn list_for(&self, id: &Id) -> Option<&[u8]> {
        self.letters
            .iter()
            .find(|(to, _)| to == id)
            .map(|(_, letter)| letter.as_slice())
    }

    pub fn crash_status(&self, checked: &CheckedMembers) -> CrashStatus {
        let current = checked.name();
        if current == self.members.name() || checked.history.contains(&self.members.name()) {
            CrashStatus::Accepted
        } else if current == self.members.before {
            CrashStatus::Pending
        } else {
            CrashStatus::Different
        }
    }

    fn encoded_len(&self) -> usize {
        self.members().len()
            + self.copy.len()
            + self.backup.as_ref().map_or(0, Vec::len)
            + self
                .letters
                .iter()
                .map(|(_, letter)| 20 + letter.len())
                .sum::<usize>()
            + 13
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let writer = Writer::with_space(self.encoded_len())
            .add(&[VERSION])
            .part(self.members())
            .part(&self.copy)
            .part(self.backup.as_deref().unwrap_or_default());
        self.letters
            .iter()
            .fold(writer, |writer, (id, letter)| writer.id(id).part(letter))
            .finish_public()
    }

    fn read(bytes: &[u8]) -> Result<Self, Refused> {
        if bytes.len() > MOST_CHANGE {
            return Err(Refused::NotReadable);
        }
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let members = Members::read(reader.part()?)?;
        let copy = reader.part()?;
        let backup = reader.part()?;
        if part_name(copy) != members.copy
            || part_name(backup) != members.backup
            || copy_name(copy)? != members.main
            || (!backup.is_empty() && backup_name(backup)? != members.main)
        {
            return Err(Refused::BadChange);
        }
        let mut letters = Vec::new();
        for (member, expected) in members.everybody().zip(&members.letters) {
            let id = reader.id()?;
            let letter = reader.part()?;
            if member.id != id || letter.is_empty() || part_name(letter) != *expected {
                return Err(Refused::BadChange);
            }
            letters.push((id, letter.to_vec()));
        }
        reader.end()?;
        Ok(Self {
            members,
            copy: copy.to_vec(),
            backup: (!backup.is_empty()).then(|| backup.to_vec()),
            letters,
        })
    }
}

/// Keep this state in one transaction with the accepted change and its letters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerState {
    head: Members,
    recovery: Option<RecoveryPair>,
    current_copy: Vec<u8>,
    let_in: Option<(Member, Vec<u8>)>,
}

impl ServerState {
    /// Call only after the user authorizes starting or resetting the server.
    pub fn start(bytes: &[u8]) -> Result<Self, Refused> {
        let change = Change::read(bytes)?;
        let mut state = Self {
            head: change.members.clone(),
            recovery: None,
            current_copy: Vec::new(),
            let_in: None,
        };
        if state.head.number == 1 && change.backup.is_none() {
            return Err(Refused::BadChange);
        }
        state.install(change)?;
        Ok(state)
    }

    pub fn apply(&mut self, bytes: &[u8]) -> Result<Change, Refused> {
        let change = Change::read(bytes)?;
        change.members.follows(&self.head)?;
        if change.members.recovery != self.head.recovery && change.backup.is_none() {
            return Err(Refused::BadChange);
        }
        self.install(change.clone())?;
        Ok(change)
    }

    fn install(&mut self, change: Change) -> Result<(), Refused> {
        let Change {
            members,
            copy,
            backup,
            ..
        } = change;
        match backup {
            Some(backup) => {
                self.recovery = Some(RecoveryPair::new(backup, copy.clone(), members.clone())?)
            }
            None => {
                if let Some(pair) = &mut self.recovery {
                    pair.refresh_copy(&copy, &members)?;
                }
            }
        }
        self.current_copy = copy;
        self.head = members;
        self.let_in = None;
        Ok(())
    }

    /// Rate limit admission requests before checking them. Persist the grant
    /// with its head. Installing a new head always ends the grant.
    pub fn let_in(&mut self, bytes: &[u8]) -> Result<(), Refused> {
        let who = read_let_in(&self.head, bytes)?;
        self.let_in = Some((who, bytes.to_vec()));
        Ok(())
    }

    pub fn view<'a>(&'a self, links: &'a [&'a [u8]]) -> ServerView<'a> {
        ServerView {
            links,
            head: Some(self.head.to_bytes()),
            recovered: self.let_in.as_ref().map(|(_, bytes)| bytes.as_slice()),
        }
    }

    /// Also compare the connection's id before accepting its requests.
    pub fn role(&self, signer: &Signer) -> Option<Role<'_>> {
        self.head.role(signer).or_else(|| {
            self.let_in
                .as_ref()
                .filter(|(who, _)| who.signer == *signer)
                .map(|(who, _)| Role::Recovered(&who.id))
        })
    }

    pub fn latest_copy(&self) -> &[u8] {
        &self.current_copy
    }

    pub fn recovery(&self) -> Option<&RecoveryPair> {
        self.recovery.as_ref()
    }
}
