//! Signed membership and the server's locked objects.
//!
//! The server saves the head and its objects in one transaction. It keeps all
//! links for offline devices. A device trusts its saved head and checks each
//! next link.
//!
//! A current device can remove every other device or change the words first.
//! There is no second authority in the chain. The user can authorize a new
//! start on the server's machine. A good device or the words can carry over
//! the history they still have. The locked data must also be reachable.
//!
//! | Link field | Bytes |
//! | --- | --- |
//! | Version, signer, signature | 1 + 32 + 64 |
//! | Origin, parent, number | 16 + 32 + 8 |
//! | Main public key | 8 + 32 |
//! | Words signer, receiver, setter | 32 + 32 + 32 |
//! | Devices, then machines | each starts with count (2), then 112 per member |
//! | First link only: earlier main keys, former machines | each starts with count (4), then 40 per key or 48 per machine |
//! | Copy, words letter, device letters | 32 per digest, in device order |
//!
//! Each member has an id (16), signer (32), receiver (32), and adder (32).
//! The signature covers all fields after the signature.
//!
//! A packet has a version (1), link, copy, words letter, and one letter per
//! device in link order. Each part has its byte count (4) in front.
//! A saved server has a version (1), the links before its head (count of 4,
//! each link with its length of 4), then a packet and optional admission
//! (each with its length of 4).

use std::{collections::HashSet, sync::Arc};

use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{Reader, VERSION, Writer},
    devices::{DeviceList, Edit, Kind, Known, open_main, seal_main},
    id::Id,
    keys::{DeviceId, MainPublic, Receiver, Signer, SigningKey},
    lock::{MOST_BYTES, hash},
    recovery::{OldList, RecoveryKey},
    sign::{Label, Signature},
};

const LINK: Label = Label::new("essorun/members/2");
const NAME: Label = Label::new("essorun/members-name/2");
const PART: Label = Label::new("essorun/change-part/2");
const LET_IN: Label = Label::new("essorun/let-in/2");
const MOST_MEMBERS: usize = 100;
const MOST_COPY: usize = MOST_BYTES + 512;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: Id,
    pub keys: DeviceId,
    pub added_by: Signer,
}

impl Member {
    pub(crate) fn new(known: &Known, added_by: Signer) -> Self {
        Self { id: known.id.clone(), keys: known.device, added_by }
    }

    fn write(&self, out: Writer) -> Writer {
        write_keys(out.id(&self.id), self.keys).add(&self.added_by.to_bytes())
    }

    fn read(input: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self { id: input.id()?, keys: read_keys(input)?, added_by: read_signer(input)? })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role<'a> {
    Device(&'a Id),
    Machine(&'a Id),
    Recovered(&'a Id),
    Words,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Archive {
    pub(crate) keys: Vec<MainPublic>,
    pub(crate) machines: Vec<(Id, Signer)>,
}

impl Archive {
    fn write(&self, out: Writer) -> Writer {
        let out = write_many(out, &self.keys, |out, key| key.write(out));
        write_many(out, &self.machines, |out, (id, signer)| out.id(id).add(&signer.to_bytes()))
    }

    fn read(input: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self {
            keys: read_many(input, 40, MainPublic::read)?,
            machines: read_many(input, 48, |input| Ok((input.id()?, read_signer(input)?)))?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Roster {
    pub(crate) origin: Id,
    pub(crate) before: MembersName,
    pub(crate) number: u64,
    pub(crate) main: MainPublic,
    pub(crate) words: DeviceId,
    pub(crate) words_by: Signer,
    pub(crate) devices: Vec<Member>,
    pub(crate) machines: Vec<Member>,
    pub(crate) archive: Archive,
}

impl Roster {
    pub(crate) fn everybody(&self) -> impl Iterator<Item = &Member> {
        self.devices.iter().chain(&self.machines)
    }

    pub(crate) fn people(&self, kind: Kind) -> &[Member] {
        match kind {
            Kind::Device => &self.devices,
            Kind::Machine => &self.machines,
        }
    }

    fn write(&self, out: Writer) -> Writer {
        let out = out.id(&self.origin).add(&self.before.0).add(&self.number.to_be_bytes());
        let out = write_keys(self.main.write(out), self.words).add(&self.words_by.to_bytes());
        let write = |out: Writer, people: &[Member]| {
            people.iter().fold(out.add(&(people.len() as u16).to_be_bytes()), |out, m| m.write(out))
        };
        let out = write(write(out, &self.devices), &self.machines);
        if self.number == 1 { self.archive.write(out) } else { out }
    }

    fn read(input: &mut Reader<'_>) -> Result<Self, Refused> {
        let origin = input.id()?;
        let before = MembersName::read(input)?;
        let number = u64::from_be_bytes(input.array()?);
        let main = MainPublic::read(input)?;
        let words = read_keys(input)?;
        let words_by = read_signer(input)?;
        let people = |input: &mut Reader<'_>| {
            let count = usize::from(u16::from_be_bytes(input.array()?));
            if count > MOST_MEMBERS {
                return Err(Refused::NotReadable);
            }
            (0..count).map(|_| Member::read(input)).collect()
        };
        let devices = people(input)?;
        let machines = people(input)?;
        let archive = if number == 1 { Archive::read(input)? } else { Archive::default() };
        Ok(Self { origin, before, number, main, words, words_by, devices, machines, archive })
    }

    fn valid(&self, by: Signer) -> bool {
        let mut ids = HashSet::new();
        let mut signers = HashSet::from([self.words.signer]);
        let mut receivers = HashSet::from([self.words.receiver, self.main.receiver]);
        self.number != 0
            && (self.number == 1) == (self.before == MembersName::FIRST)
            && self.devices.iter().any(|m| m.keys.signer == by)
            && self.devices.iter().any(|m| m.keys.signer == self.words_by)
            && receivers.len() == 2
            && self.everybody().all(|m| {
                ids.insert(&m.id) && signers.insert(m.keys.signer) && receivers.insert(m.keys.receiver)
            })
            && self.archive.keys.iter().all(|key| {
                key.epoch < self.main.epoch && receivers.insert(key.receiver)
            })
            && self.archive.machines.iter().all(|(_, signer)| signers.insert(*signer))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members {
    pub(crate) roster: Roster,
    by: Signer,
    name: MembersName,
    signed: Vec<u8>,
    copy: [u8; 32],
    words: [u8; 32],
    letters: Vec<[u8; 32]>,
}

impl Members {
    pub fn name(&self) -> MembersName { self.name }
    pub fn number(&self) -> u64 { self.roster.number }
    pub fn main(&self) -> MainPublic { self.roster.main }
    pub fn devices(&self) -> &[Member] { &self.roster.devices }
    pub fn machines(&self) -> &[Member] { &self.roster.machines }
    pub fn to_bytes(&self) -> &[u8] { &self.signed }
    pub fn signer(&self) -> Signer { self.by }

    pub(crate) fn device(&self, signer: Signer) -> Option<&Member> {
        self.devices().iter().find(|m| m.keys.signer == signer)
    }

    pub(crate) fn role(&self, signer: &Signer) -> Option<Role<'_>> {
        self.device(*signer).map(|m| Role::Device(&m.id))
            .or_else(|| self.machines().iter().find(|m| m.keys.signer == *signer).map(|m| Role::Machine(&m.id)))
            .or_else(|| (*signer == self.roster.words.signer).then_some(Role::Words))
    }

    pub(crate) fn sign(roster: Roster, by: &SigningKey, copy: &[u8], words: &[u8], letters: &[Vec<u8>]) -> Result<Self, CannotLock> {
        if roster.devices.len().max(roster.machines.len()) > MOST_MEMBERS {
            return Err(CannotLock::TooLarge);
        }
        let out = roster.write(Writer::with_space(256 + 144 * (roster.devices.len() + roster.machines.len())));
        let out = out.add(&part_name(copy)).add(&part_name(words));
        let body = letters.iter().fold(out, |out, letter| out.add(&part_name(letter))).finish_public();
        let signer = by.signer();
        let signed = Writer::with_space(97 + body.len())
            .add(&[VERSION]).add(&signer.to_bytes())
            .add(&by.sign(LINK, &body).to_bytes()).add(&body).finish_public();
        Self::read(&signed).map_err(|_| CannotLock::BadChange)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> { Self::read(bytes) }

    fn read(bytes: &[u8]) -> Result<Self, Refused> {
        if bytes.len() > MOST_COPY { return Err(Refused::NotReadable); }
        let mut input = Reader::new(bytes);
        input.version()?;
        let by = read_signer(&mut input)?;
        let signature = Signature::from_bytes(input.array()?);
        let body = input.rest();
        by.check(LINK, body, &signature)?;
        let mut input = Reader::new(body);
        let roster = Roster::read(&mut input)?;
        let copy = input.array()?;
        let words = input.array()?;
        let letters = (0..roster.devices.len()).map(|_| input.array()).collect::<Result<_, _>>()?;
        input.end()?;
        if !roster.valid(by) { return Err(Refused::BadChange); }
        Ok(Self { roster, by, name: MembersName(hash(NAME, bytes)), signed: bytes.to_vec(), copy, words, letters })
    }

    pub(crate) fn copy_fits(&self, copy: &[u8]) -> bool {
        !copy.is_empty() && copy.len() <= MOST_COPY && part_name(copy) == self.copy
    }

    fn words_fit(&self, words: &[u8]) -> bool {
        (1..=256).contains(&words.len()) && part_name(words) == self.words
    }

    pub(crate) fn letter_fits(&self, signer: Signer, bytes: &[u8]) -> bool {
        (1..=256).contains(&bytes.len()) && self.devices().iter()
            .position(|m| m.keys.signer == signer).is_some_and(|at| part_name(bytes) == self.letters[at])
    }
}

/// Keep history locally. It is never supplied by a private copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chain {
    pub(crate) links: Vec<Arc<Members>>,
    pub(crate) archive: Archive,
    signers: HashSet<Signer>,
    receivers: HashSet<Receiver>,
}

impl Chain {
    fn start(link: Members) -> Result<Self, Refused> {
        let r = &link.roster;
        if r.number != 1 || r.words_by != link.by
            || r.everybody().any(|m| m.added_by != link.by) {
            return Err(Refused::BadChange);
        }
        let mut chain = Self {
            links: Vec::new(), archive: r.archive.clone(),
            signers: r.archive.machines.iter().map(|(_, signer)| *signer).collect(),
            receivers: r.archive.keys.iter().map(|main| main.receiver).collect(),
        };
        chain.push(link);
        Ok(chain)
    }

    fn push(&mut self, link: Members) {
        let r = &link.roster;
        self.signers.extend(r.everybody().map(|m| m.keys.signer));
        self.signers.insert(r.words.signer);
        self.receivers.extend(r.everybody().map(|m| m.keys.receiver));
        self.receivers.extend([r.words.receiver, r.main.receiver]);
        self.links.push(Arc::new(link));
    }

    pub(crate) fn head(&self) -> &Members { self.links.last().expect("a chain has a first link") }

    pub(crate) fn knows(&self, name: MembersName) -> bool {
        self.links.iter().any(|link| link.name == name)
    }

    fn append(&mut self, next: Members) -> Result<(), Refused> {
        let old = self.head();
        let r = &next.roster;
        if r.before != old.name || r.origin != old.roster.origin || Some(r.number) != old.number().checked_add(1) {
            return Err(Refused::OtherMembers);
        }
        let author = old.device(next.by).ok_or(Refused::UnknownDevice)?;
        if !next.devices().contains(author) { return Err(Refused::BadChange); }
        for kind in [Kind::Device, Kind::Machine] {
            for member in r.people(kind).iter().filter(|m| !old.roster.people(kind).contains(m)) {
                if member.added_by != next.by || self.signers.contains(&member.keys.signer)
                    || self.receivers.contains(&member.keys.receiver) {
                    return Err(Refused::BadChange);
                }
            }
        }
        let words_changed = r.words != old.roster.words;
        if if words_changed {
            r.words_by != next.by || self.signers.contains(&r.words.signer)
                || self.receivers.contains(&r.words.receiver)
        } else {
            r.words_by != old.roster.words_by
                || old.device(r.words_by) != next.device(r.words_by)
        } {
            return Err(Refused::BadChange);
        }
        let rotated = r.main != old.main();
        let removed = old.devices().iter().any(|m| !next.devices().contains(m));
        if (removed || words_changed) && !rotated
            || rotated && (r.main.epoch != old.main().epoch + 1 || self.receivers.contains(&r.main.receiver)) {
            return Err(Refused::BadChange);
        }
        let gone: Vec<_> = old.machines().iter().filter(|m| !next.machines().contains(m))
            .map(|m| (m.id.clone(), m.keys.signer)).collect();
        if rotated {
            let old_main = old.main();
            self.archive.keys.push(old_main);
        }
        self.archive.machines.extend(gone);
        self.push(next);
        Ok(())
    }

    pub(crate) fn write(&self, out: Writer, include_head: bool) -> Writer {
        let links = &self.links[..self.links.len() - usize::from(!include_head)];
        write_many(out, links, |out, link| out.part(link.to_bytes()))
    }

    pub(crate) fn read(input: &mut Reader<'_>, last: Option<Members>) -> Result<Self, Refused> {
        let count = u32::from_be_bytes(input.array()?);
        let mut links = (0..count).map(|_| Members::read(input.part()?));
        let first = links.next().transpose()?.or_else(|| last.clone()).ok_or(Refused::BadChange)?;
        let mut chain = Self::start(first)?;
        for link in links { chain.append(link?)?; }
        if count != 0 && let Some(last) = last { chain.append(last)?; }
        Ok(chain)
    }
}

pub(crate) fn read_signer(input: &mut Reader<'_>) -> Result<Signer, Refused> {
    Signer::from_bytes(input.array()?).map_err(|_| Refused::NotReadable)
}
pub(crate) fn read_receiver(input: &mut Reader<'_>) -> Result<Receiver, Refused> {
    Receiver::from_bytes(input.array()?).map_err(|_| Refused::NotReadable)
}
pub(crate) fn write_keys(out: Writer, keys: DeviceId) -> Writer {
    out.add(&keys.signer.to_bytes()).add(&keys.receiver.to_bytes())
}
pub(crate) fn read_keys(input: &mut Reader<'_>) -> Result<DeviceId, Refused> {
    Ok(DeviceId { signer: read_signer(input)?, receiver: read_receiver(input)? })
}

pub(crate) fn write_many<T>(out: Writer, items: &[T], write: impl Fn(Writer, &T) -> Writer) -> Writer {
    items.iter().fold(out.add(&(items.len() as u32).to_be_bytes()), write)
}

pub(crate) fn read_many<'a, T>(input: &mut Reader<'a>, minimum: usize, read: impl Fn(&mut Reader<'a>) -> Result<T, Refused>) -> Result<Vec<T>, Refused> {
    let count = u32::from_be_bytes(input.array()?) as usize;
    if count > input.remaining() / minimum { return Err(Refused::NotReadable); }
    (0..count).map(|_| read(input)).collect()
}

fn part_name(bytes: &[u8]) -> [u8; 32] { hash(PART, bytes) }

/// Supply the advertised head, its missing links, and the admission together.
pub struct ServerView<'a> {
    links: Box<dyn Iterator<Item = &'a [u8]> + 'a>,
    head: &'a [u8],
    admission: Option<&'a [u8]>,
}

impl<'a> ServerView<'a> {
    pub fn new(links: &'a [&'a [u8]], head: &'a [u8], admission: Option<&'a [u8]>) -> Self {
        Self { links: Box::new(links.iter().copied()), head, admission }
    }
}

#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct CheckedMembers {
    pub(crate) from: MembersName,
    pub(crate) chain: Chain,
    pub admission: Option<Admission>,
}

impl CheckedMembers {
    pub fn name(&self) -> MembersName { self.chain.head().name() }

    pub(crate) fn check(mut chain: Chain, view: ServerView<'_>) -> Result<Self, Refused> {
        let from = chain.head().name();
        if view.head.len() > MOST_COPY { return Err(Refused::NotReadable); }
        let name = MembersName(hash(NAME, view.head));
        if name != from && chain.knows(name) { return Err(Refused::Older); }
        let local = chain.links.len();
        for bytes in view.links.chain(std::iter::once(view.head)) {
            if bytes == chain.head().to_bytes() { continue; }
            let link = Members::read(bytes)?;
            if chain.knows(link.name()) && chain.links.len() == local { continue; }
            chain.append(link)?;
        }
        if chain.head().name() != name { return Err(Refused::OtherMembers); }
        let admission = view.admission.map(|bytes| Admission::read(&chain, bytes)).transpose()?;
        Ok(Self { from, chain, admission })
    }

    pub fn with_words(&self, words: &RecoveryKey, id: &Id, signer: Signer) -> Result<Vec<u8>, CannotLock> {
        if words.public() != self.chain.head().roster.words { return Err(CannotLock::OtherWords); }
        if !Admission::available(&self.chain, id, signer) { return Err(CannotLock::AlreadyKnown); }
        let body = Writer::with_space(80).add(&self.name().0).id(id).add(&signer.to_bytes()).finish_public();
        Ok(Writer::with_space(145).add(&[VERSION])
            .add(&words.signing().sign(LET_IN, &body).to_bytes()).add(&body).finish_public())
    }
}

/// Read-only access for one signer at one head. Its wire size is 145 bytes:
/// version (1), signature (64), head (32), id (16), signer (32).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    pub id: Id,
    pub signer: Signer,
}

impl Admission {
    fn available(chain: &Chain, id: &Id, signer: Signer) -> bool {
        !chain.signers.contains(&signer) && chain.head().roster.everybody().all(|m| m.id != *id)
    }

    fn read(chain: &Chain, bytes: &[u8]) -> Result<Self, Refused> {
        let mut input = Reader::new(bytes);
        input.version()?;
        let signature = Signature::from_bytes(input.array()?);
        let body = input.rest();
        let mut input = Reader::new(body);
        let head = MembersName::read(&mut input)?;
        let id = input.id()?;
        let signer = read_signer(&mut input)?;
        input.end()?;
        if head != chain.head().name() { return Err(Refused::OtherMembers); }
        chain.head().roster.words.signer.check(LET_IN, body, &signature)?;
        if !Self::available(chain, &id, signer) { return Err(Refused::BadChange); }
        Ok(Self { id, signer })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashStatus { Accepted, Pending, Different }

#[derive(Debug, Clone, PartialEq, Eq)]
struct Packet {
    head: Members,
    copy: Vec<u8>,
    words: Vec<u8>,
    letters: Vec<Vec<u8>>,
}

impl Packet {
    fn bytes(&self) -> Vec<u8> {
        let out = Writer::with_space(13 + self.head.signed.len() + self.copy.len() + self.words.len()
            + self.letters.iter().map(|part| 4 + part.len()).sum::<usize>())
            .add(&[VERSION]).part(self.head.to_bytes()).part(&self.copy).part(&self.words);
        self.letters.iter().fold(out, |out, part| out.part(part)).finish_public()
    }

    fn read(bytes: &[u8]) -> Result<Self, Refused> {
        let mut input = Reader::new(bytes);
        input.version()?;
        let head = Members::read(input.part()?)?;
        let copy = input.part()?;
        let words = input.part()?;
        if !head.copy_fits(copy) || !head.words_fit(words) { return Err(Refused::BadChange); }
        let letters = head.devices().iter().map(|m| {
            let letter = input.part()?;
            if !head.letter_fits(m.keys.signer, letter) { return Err(Refused::BadChange); }
            Ok(letter.to_vec())
        }).collect::<Result<_, _>>()?;
        input.end()?;
        Ok(Self { head, copy: copy.to_vec(), words: words.to_vec(), letters })
    }
}

#[derive(Debug)]
pub struct Change {
    packet: Packet,
    next: DeviceList,
}

impl Change {
    pub fn start(this: Known, by: &SigningKey, words: &RecoveryKey) -> Result<Self, CannotLock> {
        DeviceList::start(None, this, by, words)
    }

    pub fn new(list: &DeviceList, by: &SigningKey, edit: Edit<'_>) -> Result<Self, CannotLock> {
        list.edit(by, edit)
    }

    pub(crate) fn build(previous: Option<Chain>, roster: Roster, mut next: DeviceList, by: &SigningKey) -> Result<Self, CannotLock> {
        let main = next.key_for(roster.main.name()).ok_or(CannotLock::OtherKey)?;
        let copy = next.lock_copy(main, &roster)?;
        let words = seal_main(main, roster.words.receiver)?;
        let letters = roster.devices.iter().map(|m| seal_main(main, m.keys.receiver)).collect::<Result<Vec<_>, _>>()?;
        let head = Members::sign(roster, by, &copy, &words, &letters)?;
        let chain = match previous {
            Some(mut chain) => { chain.append(head.clone()).map_err(|_| CannotLock::BadChange)?; chain }
            None => Chain::start(head.clone()).map_err(|_| CannotLock::BadChange)?,
        };
        next.set_chain(chain);
        Ok(Self { packet: Packet { head, copy, words, letters }, next })
    }

    /// The name comes from the server's accepted head. Save the list before use.
    pub fn accepted(self, head: MembersName) -> Result<DeviceList, CannotLock> {
        (self.packet.head.name() == head).then_some(self.next).ok_or(CannotLock::OldList)
    }

    pub fn crash_status(&self, checked: &CheckedMembers) -> CrashStatus {
        if checked.chain.knows(self.packet.head.name()) {
            CrashStatus::Accepted
        } else if checked.name() == self.packet.head.roster.before {
            CrashStatus::Pending
        } else {
            CrashStatus::Different
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> { self.packet.bytes() }
    pub fn members(&self) -> &Members { &self.packet.head }

    /// Version (1), public packet and local list, each with a length (4).
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        let packet = self.to_bytes();
        let next = self.next.to_secret_bytes();
        Writer::with_space(9 + packet.len() + next.len()).add(&[VERSION]).part(&packet).part(&next).finish()
    }

    pub fn from_own_database(bytes: &[u8]) -> Result<Self, Refused> {
        let mut input = Reader::new(bytes);
        input.version()?;
        let packet = Packet::read(input.part()?)?;
        let next = DeviceList::from_own_database(input.part()?)?;
        input.end()?;
        if next.members() != &packet.head { return Err(Refused::BadChange); }
        Ok(Self { packet, next })
    }
}

#[derive(Debug, Clone)]
pub struct ServerState {
    chain: Chain,
    packet: Packet,
    admission: Option<(Admission, Vec<u8>)>,
}

impl ServerState {
    /// Call on the server's machine after the user authorizes a new start.
    pub fn start(bytes: &[u8]) -> Result<Self, Refused> {
        let packet = Packet::read(bytes)?;
        let chain = Chain::start(packet.head.clone())?;
        Ok(Self { chain, packet, admission: None })
    }

    pub fn apply(&mut self, bytes: &[u8]) -> Result<MembersName, Refused> {
        let packet = Packet::read(bytes)?;
        if packet == self.packet { return Ok(self.head().name()); }
        self.chain.append(packet.head.clone())?;
        self.packet = packet;
        self.admission = None;
        Ok(self.head().name())
    }

    pub fn head(&self) -> &Members { self.chain.head() }
    pub fn copy(&self) -> &[u8] { &self.packet.copy }

    pub fn letter_for(&self, signer: Signer) -> Option<&[u8]> {
        let at = self.head().devices().iter().position(|m| m.keys.signer == signer)?;
        Some(&self.packet.letters[at])
    }

    /// Ask for links after the local number, or use zero to send all links.
    /// A peer still checks the names, even when the numbers match.
    pub fn view(&self, after: u64) -> ServerView<'_> {
        let skip = usize::try_from(after).unwrap_or(usize::MAX);
        ServerView {
            links: Box::new(self.chain.links.iter().skip(skip).map(|link| link.to_bytes())),
            head: self.head().to_bytes(),
            admission: self.admission.as_ref().map(|(_, bytes)| bytes.as_slice()),
        }
    }

    /// Slow down attempts at admission before checking the signature.
    pub fn let_in(&mut self, bytes: &[u8]) -> Result<(), Refused> {
        self.admission = Some((Admission::read(&self.chain, bytes)?, bytes.to_vec()));
        Ok(())
    }

    pub fn role(&self, signer: &Signer) -> Option<Role<'_>> {
        self.head().role(signer).or_else(|| {
            let (who, _) = self.admission.as_ref()?;
            (who.signer == *signer).then_some(Role::Recovered(&who.id))
        })
    }

    /// The other devices cannot check the words' letter. A change by an
    /// honest device writes it again, including when removing a bad device.
    pub fn restore(&self, words: &RecoveryKey) -> Result<OldList, Refused> {
        if words.public() != self.head().roster.words { return Err(Refused::OtherKey); }
        let main = open_main(&words.lock_key(), self.head().main(), &self.packet.words)?;
        DeviceList::recover(self.chain.clone(), main, self.copy()).map(OldList)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.chain.write(Writer::with_space(0).add(&[VERSION]), false)
            .part(&self.packet.bytes())
            .part(self.admission.as_ref().map_or(&[], |(_, bytes)| bytes))
            .finish_public()
    }

    pub fn from_own_database(bytes: &[u8]) -> Result<Self, Refused> {
        let mut input = Reader::new(bytes);
        input.version()?;
        let start = input.clone();
        let count = u32::from_be_bytes(input.array()?);
        for _ in 0..count { input.part()?; }
        let packet = Packet::read(input.part()?)?;
        let admission = input.part()?;
        input.end()?;
        let chain = Chain::read(&mut start.clone(), Some(packet.head.clone()))?;
        let mut state = Self { chain, packet, admission: None };
        if !admission.is_empty() { state.let_in(admission)?; }
        Ok(state)
    }
}
