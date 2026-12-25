//! The private views of a signed membership chain.
//!
//! Keep the accepted head and the draft separately. After a crash, compare the
//! signed names before adopting a draft. After opening a change, save the head
//! and its view together before using new keys or sending a confirmation.

use std::collections::HashSet;

use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer, random},
    id::Id,
    keys::{DeviceId, DeviceKeys, KeyName, MainKey, MainPublic, Receiver, Signer, SigningKey},
    letter,
    lock::hash,
    members::{
        CheckedMembers, MOST_HISTORY, Member, Members, MembersName, Role, ServerView, read_let_in,
        read_many,
    },
    name::Name,
    recovery::RecoveryKey,
    sign::{Label, Signature},
};

const LIST: Label = Label::new("essorun/device-list/1");
const LIST_HASH: Label = Label::new("essorun/list-hash/1");
const CONFIRMED: Label = Label::new("essorun/list-confirmed/1");
pub(crate) const MOST_KNOWN: usize = 100;
pub(crate) const KNOWN: usize = ID + 64 + 2 + 4 * Name::MOST_LETTERS;
pub(crate) const MOST_LIST: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Machine = 1,
    Device = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub id: Id,
    pub device: DeviceId,
    pub name: Name,
}

impl Known {
    pub fn member(&self) -> Member {
        Member {
            id: self.id.clone(),
            signer: self.device.signer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Former {
    pub id: Id,
    pub signer: Signer,
    pub name: Name,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DeviceList {
    origin: Id,
    number: u64,
    before: MembersName,
    salt: [u8; 16],
    devices: Vec<Known>,
    view: View,
    head: Option<Members>,
    history: Vec<MembersName>,
    machine_ready: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum View {
    Machine(MainPublic),
    Device(Box<Private>),
}

#[derive(Debug, PartialEq, Eq)]
struct Private {
    main: MainKey,
    older: Vec<MainKey>,
    machines: Vec<Known>,
    former: Vec<Former>,
    retired: Vec<Signer>,
    recovery: Signer,
    words_by: Signer,
    history_gap: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    Same,
    Behind,
    /// Check the missing links. Report a fork if they do not follow your head.
    Ahead,
    Different,
}

/// What changed since the receiver last accepted a list.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct ListChanges {
    pub by: Signer,
    pub added: Vec<Member>,
    pub removed: Vec<Member>,
    pub new_main: bool,
    pub new_words: bool,
    pub history_gap: bool,
}

impl DeviceList {
    pub fn first(this: Known, words: &RecoveryKey) -> Self {
        Self {
            origin: Id::random(),
            number: 1,
            before: MembersName::FIRST,
            salt: *random(),
            view: View::Device(Box::new(Private {
                main: MainKey::after(0),
                older: Vec::new(),
                machines: Vec::new(),
                former: Vec::new(),
                retired: Vec::new(),
                recovery: words.signer(),
                words_by: this.device.signer,
                history_gap: false,
            })),
            devices: vec![this],
            head: None,
            history: Vec::new(),
            machine_ready: false,
        }
    }

    pub fn number(&self) -> u64 {
        self.number
    }

    pub fn main(&self) -> MainPublic {
        match &self.view {
            View::Machine(main) => *main,
            View::Device(own) => own.main.public(),
        }
    }

    pub fn main_key(&self) -> Result<&MainKey, CannotLock> {
        Ok(&self.private()?.main)
    }

    pub fn main_for(&self, name: KeyName) -> Option<&MainKey> {
        let own = self.private().ok()?;
        std::iter::once(&own.main)
            .chain(&own.older)
            .find(|key| key.public().name() == name)
    }

    pub fn devices(&self) -> &[Known] {
        &self.devices
    }

    pub fn signers(&self) -> Vec<Signer> {
        self.devices
            .iter()
            .map(|known| known.device.signer)
            .collect()
    }

    pub fn machines(&self) -> &[Known] {
        self.private().map_or(&[], |own| &own.machines)
    }

    pub fn former(&self) -> &[Former] {
        self.private().map_or(&[], |own| &own.former)
    }

    pub fn recovery(&self) -> Option<Signer> {
        self.private().ok().map(|own| own.recovery)
    }

    pub fn history_gap(&self) -> bool {
        self.private().is_ok_and(|own| own.history_gap)
    }

    pub fn present_signer(&self, machine: &Id) -> Option<Signer> {
        self.machines()
            .iter()
            .find(|known| known.id == *machine)
            .map(|known| known.device.signer)
    }

    /// The signers of this machine, oldest first.
    pub fn history_signers<'a>(&'a self, machine: &'a Id) -> impl Iterator<Item = Signer> + 'a {
        self.former()
            .iter()
            .filter(|known| known.id == *machine)
            .map(|known| known.signer)
            .chain(self.present_signer(machine))
    }

    pub fn members(&self) -> Result<&Members, CannotLock> {
        self.head.as_ref().ok_or(CannotLock::OldList)
    }

    /// Resume commands after loading a machine's saved list. Get `trusted`
    /// directly from a trusted device or a local pin protected from rollback.
    /// If neither is available, pair again. A server reply is not a trusted pin.
    pub fn resume_machine(&mut self, trusted: MembersName) -> Result<(), Refused> {
        if self.kind() != Kind::Machine {
            return Err(Refused::OtherKind);
        }
        if self.head.as_ref().is_none_or(|head| head.name() != trusted) {
            return Err(Refused::OtherMembers);
        }
        self.machine_ready = true;
        Ok(())
    }

    pub(crate) fn machine_ready(&self) -> bool {
        self.machine_ready
    }

    pub(crate) fn pairing_agreed(&mut self) {
        self.machine_ready = self.kind() == Kind::Machine;
    }

    pub(crate) fn knows(&self, name: MembersName) -> bool {
        self.head.as_ref().is_some_and(|head| head.name() == name) || self.history.contains(&name)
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

    fn private_mut(&mut self) -> Result<&mut Private, CannotLock> {
        match &mut self.view {
            View::Device(own) => Ok(own),
            View::Machine(_) => Err(CannotLock::OtherKind),
        }
    }

    pub fn with(
        &self,
        kind: Kind,
        new: Known,
        server: &CheckedMembers,
    ) -> Result<Self, CannotLock> {
        let mut next = self.next(server)?;
        next.add(kind, new, false)?;
        next.finish_edit()
    }

    /// Use only when the user confirms that this machine replaces a former one.
    pub fn replace_machine(&self, new: Known, server: &CheckedMembers) -> Result<Self, CannotLock> {
        let mut next = self.next(server)?;
        next.add(Kind::Machine, new, true)?;
        next.finish_edit()
    }

    fn add(&mut self, kind: Kind, new: Known, replace: bool) -> Result<(), CannotLock> {
        let own = self.private()?;
        if self.everybody().any(|known| clash(known, &new))
            || own.retired.contains(&new.device.signer)
        {
            return Err(CannotLock::AlreadyKnown);
        }
        if own.former.iter().any(|former| former.id == new.id) {
            if !replace || kind != Kind::Machine {
                return Err(CannotLock::FormerMachine);
            }
        } else if replace {
            return Err(CannotLock::NotInList);
        }
        let list = match kind {
            Kind::Device => &mut self.devices,
            Kind::Machine => &mut self.private_mut()?.machines,
        };
        if list.len() == MOST_KNOWN {
            return Err(CannotLock::TooLarge);
        }
        list.push(new);
        Ok(())
    }

    pub fn without(&self, gone: &Signer, server: &CheckedMembers) -> Result<Self, CannotLock> {
        self.remove(gone, None, server)
    }

    pub fn without_and_new_words(
        &self,
        gone: &Signer,
        words: &RecoveryKey,
        server: &CheckedMembers,
    ) -> Result<Self, CannotLock> {
        self.remove(gone, Some(words), server)
    }

    fn remove(
        &self,
        gone: &Signer,
        words: Option<&RecoveryKey>,
        server: &CheckedMembers,
    ) -> Result<Self, CannotLock> {
        let mut next = self.next(server)?;
        let device = next.remove_known(gone)?;
        if device || words.is_some() {
            next.private_mut()?.rotate(server.head.main().epoch());
        }
        next.set_words(server, words)?;
        next.finish_edit()
    }

    fn remove_known(&mut self, gone: &Signer) -> Result<bool, CannotLock> {
        let count = self.devices.len();
        self.devices.retain(|known| known.device.signer != *gone);
        if self.devices.is_empty() {
            return Err(CannotLock::LastDevice);
        }
        let removed_device = self.devices.len() != count;
        let own = self.private_mut()?;
        let previous = own.machines.len();
        own.retire_machines(|known| known.device.signer == *gone);
        if !removed_device && previous == own.machines.len() {
            return Err(CannotLock::NotInList);
        }
        own.retired.push(*gone);
        Ok(removed_device)
    }

    pub fn with_new_main(&self, server: &CheckedMembers) -> Result<Self, CannotLock> {
        let mut next = self.next(server)?;
        next.private_mut()?.rotate(server.head.main().epoch());
        next.finish_edit()
    }

    pub fn with_new_words(
        &self,
        words: &RecoveryKey,
        server: &CheckedMembers,
    ) -> Result<Self, CannotLock> {
        let mut next = self.with_new_main(server)?;
        next.set_words(server, Some(words))?;
        next.finish_edit()
    }

    fn set_words(
        &mut self,
        server: &CheckedMembers,
        words: Option<&RecoveryKey>,
    ) -> Result<(), CannotLock> {
        let setter_stays = self
            .devices
            .iter()
            .any(|known| known.device.signer == server.head.words_by);
        let own = self.private_mut()?;
        if let Some(words) = words {
            if words.signer() == server.head.recovery() {
                return Err(CannotLock::OtherWords);
            }
            own.recovery = words.signer();
        } else if !setter_stays {
            return Err(CannotLock::WordsNeeded);
        }
        Ok(())
    }

    /// Make a new list after a checked head whose letter is unavailable. The
    /// missing list's additions need pairing again. Show any history gap.
    pub fn go_on(
        &self,
        server: &CheckedMembers,
        gone: Option<&Signer>,
        words: Option<&RecoveryKey>,
    ) -> Result<Self, CannotLock> {
        let current = self.matches_base(server)?;
        if current == server.name() {
            return Err(CannotLock::NotNeeded);
        }
        let mut next = self.after(server)?;
        next.devices
            .retain(|known| server.head.devices().contains(&known.member()));
        if next.devices.is_empty() {
            return Err(CannotLock::LastDevice);
        }
        let own = next.private_mut()?;
        own.retire_machines(|known| !server.head.machines().contains(&known.member()));
        own.recovery = server.head.recovery();
        own.words_by = server.head.words_by;
        own.retired = server.head.retired.clone();
        own.history_gap = true;
        own.rotate(server.head.main().epoch());
        if let Some(gone) = gone {
            next.remove_known(gone)?;
        }
        let dropped = server
            .head
            .devices()
            .iter()
            .chain(server.head.machines())
            .filter(|member| !next.everybody().any(|known| known.member() == **member))
            .map(|member| member.signer)
            .collect::<Vec<_>>();
        let own = next.private_mut()?;
        for signer in dropped {
            if !own.retired.contains(&signer) {
                own.retired.push(signer);
            }
        }
        next.set_words(server, words)?;
        next.finish_edit()
    }

    pub(crate) fn start_again(&self, this: Known, words: &RecoveryKey) -> Result<Self, CannotLock> {
        let old = self.private()?;
        if old.recovery != words.signer() {
            return Err(CannotLock::OtherWords);
        }
        if self.everybody().any(|known| clash(known, &this))
            || old.retired.contains(&this.device.signer)
        {
            return Err(CannotLock::AlreadyKnown);
        }
        let mut next = Self::first(this, words);
        let own = next.private_mut()?;
        own.main = MainKey::after(old.main.epoch());
        own.older = old
            .older
            .iter()
            .chain(std::iter::once(&old.main))
            .map(MainKey::copy)
            .collect();
        own.former.clone_from(&old.former);
        own.machines.clone_from(&old.machines);
        own.retire_machines(|_| true);
        own.retired.clone_from(&old.retired);
        own.retired
            .extend(self.everybody().map(|known| known.device.signer));
        own.history_gap = old.history_gap;
        next.finish_edit()
    }

    fn next(&self, server: &CheckedMembers) -> Result<Self, CannotLock> {
        if self.matches_base(server)? != server.name() {
            return Err(CannotLock::OldList);
        }
        self.after(server)
    }

    fn matches_base(&self, server: &CheckedMembers) -> Result<MembersName, CannotLock> {
        let current = self.members()?.name();
        if current != server.from {
            return Err(CannotLock::OldList);
        }
        Ok(current)
    }

    fn after(&self, server: &CheckedMembers) -> Result<Self, CannotLock> {
        let own = self.private()?;
        let number = server.head.number() + 1;
        if number > u64::MAX / 2 {
            return Err(CannotLock::TooLarge);
        }
        let mut history = server.history.clone();
        push_history(&mut history, server.name());
        Ok(Self {
            origin: self.origin.clone(),
            number,
            before: server.name(),
            salt: *random(),
            devices: self.devices.clone(),
            head: None,
            history,
            machine_ready: false,
            view: View::Device(Box::new(Private {
                main: own.main.copy(),
                older: own.older.iter().map(MainKey::copy).collect(),
                machines: own.machines.clone(),
                former: own.former.clone(),
                retired: own.retired.clone(),
                recovery: own.recovery,
                words_by: own.words_by,
                history_gap: own.history_gap,
            })),
        })
    }

    fn finish_edit(self) -> Result<Self, CannotLock> {
        let own = self.private()?;
        if own.older.len().max(own.former.len()).max(own.retired.len()) > MOST_HISTORY {
            return Err(CannotLock::HistoryFull);
        }
        self.valid().then_some(self).ok_or(CannotLock::BadChange)
    }
}

impl Private {
    fn rotate(&mut self, epoch: u64) {
        let old = std::mem::replace(&mut self.main, MainKey::after(epoch));
        self.older.push(old);
    }

    fn retire_machines(&mut self, removed: impl Fn(&Known) -> bool) {
        self.former.extend(
            self.machines
                .extract_if(.., |known| removed(known))
                .map(|known| Former {
                    id: known.id,
                    signer: known.device.signer,
                    name: known.name,
                }),
        );
    }
}

impl DeviceList {
    pub fn check_members(&self, view: ServerView<'_>) -> Result<CheckedMembers, Refused> {
        let mut head = self.head.clone().ok_or(Refused::OtherMembers)?;
        let from = head.name();
        let mut history = self.history.clone();
        let mut links = view.links.iter().copied().chain(view.head).peekable();
        while let Some(link) = links.next() {
            if link == head.to_bytes() {
                continue;
            }
            let next = Members::read(link)?;
            if links.peek().is_none() && self.history.contains(&next.name()) {
                return Err(Refused::Older);
            }
            next.follows(&head)?;
            push_history(&mut history, head.name());
            head = next;
        }
        let recovered = view
            .recovered
            .map(|bytes| read_let_in(&head, bytes))
            .transpose()?;
        Ok(CheckedMembers {
            from,
            head,
            history,
            recovered,
        })
    }

    pub(crate) fn check_draft(
        &mut self,
        previous: Option<&Members>,
        by: &SigningKey,
    ) -> Result<(), CannotLock> {
        if self.head.is_some() || self.before != previous.map_or(MembersName::FIRST, Members::name)
        {
            return Err(CannotLock::OldList);
        }
        let by = by.signer();
        if !self.signers().contains(&by) || previous.is_some_and(|old| !old.is_device(&by)) {
            return Err(CannotLock::OtherSigner);
        }
        let own = self.private_mut()?;
        own.words_by = match previous {
            Some(old) if own.recovery == old.recovery() => old.words_by,
            _ => by,
        };
        self.valid().then_some(()).ok_or(CannotLock::BadChange)
    }

    pub(crate) fn write_members(&self, device: [u8; 32], machine: [u8; 32]) -> Writer {
        let own = self.private().expect("only a device can sign a list");
        let writer = Writer::with_space(256 * 1024)
            .id(&self.origin)
            .add(&self.before.to_bytes())
            .add(&self.number.to_be_bytes())
            .add(&self.main().name().to_bytes())
            .add(&own.recovery.to_bytes())
            .add(&own.words_by.to_bytes());
        let write = |writer: Writer, known: &Known| {
            writer.id(&known.id).add(&known.device.signer.to_bytes())
        };
        let writer = write_list(writer, &self.devices, write);
        let writer = write_list(writer, &own.machines, write);
        write_list(writer, &own.retired, |writer, signer| {
            writer.add(&signer.to_bytes())
        })
        .add(&device)
        .add(&machine)
    }

    pub(crate) fn view_digest(&self, kind: Kind) -> Result<[u8; 32], CannotLock> {
        Ok(hash(LIST_HASH, &self.view_content(kind)?))
    }

    pub(crate) fn bind_recovered(&mut self, head: Members) -> Result<(), Refused> {
        if !self.fits(&head) {
            return Err(Refused::BadList);
        }
        self.committed(head);
        Ok(())
    }

    pub(crate) fn committed(&mut self, head: Members) {
        self.head = Some(head);
    }

    pub(crate) fn lock(&self, signing: &SigningKey, to: &Known) -> Result<Vec<u8>, CannotLock> {
        let kind = self.kind_for(to)?;
        let content = self.view_content(kind)?;
        letter::lock(LIST, signing, &to.device.receiver, &content)
    }

    /// Both the link and the letter must belong to this checked change.
    pub fn open_next(
        &self,
        keys: &DeviceKeys,
        server: &CheckedMembers,
        locked: &[u8],
    ) -> Result<(Self, ListChanges), Refused> {
        let old = self.head.as_ref().ok_or(Refused::OtherMembers)?;
        let head = &server.head;
        if server.from != old.name() {
            return Err(Refused::OtherMembers);
        }
        if head.name() == old.name() {
            return Err(Refused::Older);
        }
        let signed_by = head.signer();
        let invalid = || Refused::BadListFrom(Box::new(signed_by));
        let own = keys.signing.signer();
        let id = match (self.kind(), head.role(&own)) {
            (Kind::Device, Some(Role::Device(id))) | (Kind::Machine, Some(Role::Machine(id))) => id,
            _ => return Err(Refused::Removed),
        };
        if locked.len() > MOST_LIST || !head.letter_fits(id, locked) {
            return Err(invalid());
        }
        let (by, content) =
            letter::open(LIST, &keys.lock, &[signed_by], locked).map_err(|_| invalid())?;
        let mut next = Self::read_content(&content).map_err(|_| invalid())?;
        if next.kind() != self.kind()
            || !next.fits(head)
            || (next.kind() == Kind::Device && !next.devices.iter().any(|d| d.device == keys.id()))
        {
            return Err(invalid());
        }
        let mut history_gap = next.history_gap();
        if let Ok(own) = self.private() {
            let loses_key = std::iter::once(&own.main)
                .chain(&own.older)
                .any(|key| next.main_for(key.public().name()).is_none());
            let mut known_signers = self
                .former()
                .iter()
                .map(|former| (&former.id, former.signer))
                .chain(
                    self.machines()
                        .iter()
                        .map(|known| (&known.id, known.device.signer)),
                );
            let loses_signer = known_signers
                .any(|(id, signer)| !next.history_signers(id).any(|next| next == signer));
            if (loses_key || loses_signer) && !history_gap {
                return Err(invalid());
            }
            history_gap |= loses_key || loses_signer;
        }
        next.history.clone_from(&server.history);
        next.committed(head.clone());
        next.machine_ready = self.machine_ready;
        let previous = old.devices.iter().chain(&old.machines);
        let current = head.devices.iter().chain(&head.machines);
        let added = current
            .clone()
            .filter(|member| !previous.clone().any(|p| p == *member))
            .cloned()
            .collect();
        let removed = previous
            .filter(|member| !current.clone().any(|p| p == *member))
            .cloned()
            .collect();
        let changes = ListChanges {
            by,
            added,
            removed,
            new_main: old.main() != head.main(),
            new_words: old.recovery() != head.recovery(),
            history_gap,
        };
        Ok((next, changes))
    }

    pub fn confirm(&self, own: &Id, signing: &SigningKey) -> Vec<u8> {
        let name = self.head.as_ref().map_or(MembersName::FIRST, Members::name);
        let content = Writer::with_space(ID + 40)
            .id(own)
            .add(&self.number.to_be_bytes())
            .add(&name.to_bytes())
            .finish_public();
        Writer::with_space(65 + content.len())
            .add(&[VERSION])
            .add(&signing.sign(CONFIRMED, &content).to_bytes())
            .add(&content)
            .finish_public()
    }

    pub fn check_confirmation(&self, bytes: &[u8]) -> Result<(Id, Agreement), Refused> {
        let head = self.head.as_ref().ok_or(Refused::OtherMembers)?;
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let signature = Signature::from_bytes(reader.array()?);
        let content = reader.rest();
        let mut reader = Reader::new(content);
        let id = reader.id()?;
        let number = read_number(&mut reader)?;
        let name = MembersName::read(&mut reader)?;
        reader.end()?;
        let who = head
            .devices
            .iter()
            .chain(&head.machines)
            .find(|who| who.id == id)
            .ok_or(Refused::UnknownDevice)?;
        who.signer.check(CONFIRMED, content, &signature)?;
        let agreement = if name == head.name() && number == head.number() {
            Agreement::Same
        } else if self.history.contains(&name) {
            Agreement::Behind
        } else if number > head.number() {
            Agreement::Ahead
        } else {
            Agreement::Different
        };
        Ok((id, agreement))
    }

    /// Save locally. The machine's view holds no main key secret.
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        let signed = self.head.as_ref().map_or(&[][..], Members::to_bytes);
        let content = self.content();
        let writer =
            Writer::with_space(11 + signed.len() + content.len() + 32 * self.history.len())
                .add(&[VERSION])
                .part(signed)
                .part(&content);
        write_list(writer, &self.history, |writer, name| {
            writer.add(&name.to_bytes())
        })
        .finish()
    }

    pub fn from_own_database(bytes: &[u8]) -> Result<Self, Refused> {
        if bytes.len() > MOST_LIST {
            return Err(Refused::NotReadable);
        }
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let signed = reader.part()?;
        let mut list = Self::read_content(reader.part()?)?;
        list.history = read_many(&mut reader, MOST_HISTORY, MembersName::read)?;
        reader.end()?;
        if !signed.is_empty() {
            let members = Members::from_own_database(signed)?;
            if !list.fits(&members) {
                return Err(Refused::BadList);
            }
            list.committed(members);
        }
        Ok(list)
    }

    pub(crate) fn view_for(&self, to: &Known) -> Result<Self, CannotLock> {
        let kind = self.kind_for(to)?;
        let mut list =
            Self::read_content(&self.view_content(kind)?).map_err(|_| CannotLock::BadChange)?;
        list.history.clone_from(&self.history);
        list.head.clone_from(&self.head);
        Ok(list)
    }

    fn kind_for(&self, to: &Known) -> Result<Kind, CannotLock> {
        let matches = |known: &Known| known.id == to.id && known.device == to.device;
        if self.devices.iter().any(matches) {
            Ok(Kind::Device)
        } else if self.machines().iter().any(matches) {
            Ok(Kind::Machine)
        } else {
            Err(CannotLock::NotInList)
        }
    }

    pub(crate) fn content(&self) -> Zeroizing<Vec<u8>> {
        self.view_content(self.kind())
            .expect("the list can write its own view")
    }

    fn view_content(&self, kind: Kind) -> Result<Zeroizing<Vec<u8>>, CannotLock> {
        let space = 256
            + (self.everybody().count() + self.former().len()) * KNOWN
            + self.private().map_or(0, |own| {
                own.older.len() * MainKey::LENGTH + own.retired.len() * 32
            });
        let writer = Writer::with_space(space)
            .id(&self.origin)
            .add(&self.before.to_bytes())
            .add(&self.number.to_be_bytes())
            .add(&self.salt)
            .add(&[kind as u8]);
        let writer = match kind {
            Kind::Device => self.private()?.main.write(writer),
            Kind::Machine => self.main().write(writer),
        };
        let writer = write_list(writer, &self.devices, write_known);
        if kind == Kind::Machine {
            return Ok(writer.finish());
        }
        let own = self.private()?;
        let writer = write_list(writer, &own.machines, write_known);
        let writer = write_list(writer, &own.former, |writer, former| {
            writer
                .id(&former.id)
                .add(&former.signer.to_bytes())
                .name(&former.name)
        });
        let writer = write_list(writer, &own.older, |writer, key| key.write(writer));
        let writer = write_list(writer, &own.retired, |writer, signer| {
            writer.add(&signer.to_bytes())
        });
        Ok(writer
            .add(&own.recovery.to_bytes())
            .add(&own.words_by.to_bytes())
            .add(&[u8::from(own.history_gap)])
            .finish())
    }

    pub(crate) fn read_content(bytes: &[u8]) -> Result<Self, Refused> {
        if bytes.len() > MOST_LIST {
            return Err(Refused::NotReadable);
        }
        let mut reader = Reader::new(bytes);
        let list = Self::read(&mut reader)?;
        reader.end()?;
        Ok(list)
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        let origin = reader.id()?;
        let before = MembersName::read(reader)?;
        let number = read_number(reader)?;
        let salt = reader.array()?;
        let kind = read_kind(reader)?;
        let (devices, view) = match kind {
            Kind::Machine => {
                let main = MainPublic::read(reader)?;
                (
                    read_many(reader, MOST_KNOWN, read_known)?,
                    View::Machine(main),
                )
            }
            Kind::Device => {
                let main = MainKey::read(reader)?;
                let devices = read_many(reader, MOST_KNOWN, read_known)?;
                let machines = read_many(reader, MOST_KNOWN, read_known)?;
                let former = read_many(reader, MOST_HISTORY, read_former)?;
                let older = read_many(reader, MOST_HISTORY, MainKey::read)?;
                let retired = read_many(reader, MOST_HISTORY, read_signer)?;
                let recovery = read_signer(reader)?;
                let words_by = read_signer(reader)?;
                let history_gap = match reader.array()? {
                    [0] => false,
                    [1] => true,
                    _ => return Err(Refused::NotReadable),
                };
                (
                    devices,
                    View::Device(Box::new(Private {
                        main,
                        older,
                        machines,
                        former,
                        retired,
                        recovery,
                        words_by,
                        history_gap,
                    })),
                )
            }
        };
        let list = Self {
            origin,
            before,
            number,
            salt,
            devices,
            view,
            head: None,
            history: Vec::new(),
            machine_ready: false,
        };
        list.valid().then_some(list).ok_or(Refused::BadList)
    }

    fn fits(&self, head: &Members) -> bool {
        self.origin == head.origin
            && self.before == head.before
            && self.number == head.number()
            && self.main().name() == head.main()
            && self
                .devices
                .iter()
                .map(Known::member)
                .eq(head.devices().iter().cloned())
            && self.private().ok().is_none_or(|own| {
                own.recovery == head.recovery()
                    && own.words_by == head.words_by
                    && own.retired == head.retired
                    && own
                        .machines
                        .iter()
                        .map(Known::member)
                        .eq(head.machines().iter().cloned())
            })
            && self.view_digest(self.kind()) == Ok(head.view(self.kind()))
    }

    fn valid(&self) -> bool {
        let count = self.everybody().count();
        let ids: HashSet<_> = self.everybody().map(|known| &known.id).collect();
        let signers: HashSet<_> = self.everybody().map(|known| known.device.signer).collect();
        let receivers: HashSet<_> = self
            .everybody()
            .map(|known| known.device.receiver)
            .collect();
        self.number > 0
            && self.main().epoch <= u64::MAX / 2
            && !self.devices.is_empty()
            && self.devices.len() <= MOST_KNOWN
            && self.machines().len() <= MOST_KNOWN
            && ids.len() == count
            && signers.len() == count
            && receivers.len() == count
            && self.private().ok().is_none_or(|own| {
                let retired: HashSet<_> = own.retired.iter().copied().collect();
                own.older.len() <= MOST_HISTORY
                    && own.retired.len() <= MOST_HISTORY
                    && own.former.len() <= MOST_HISTORY
                    && !signers.contains(&own.recovery)
                    && retired.is_disjoint(&signers)
                    && retired.len() == own.retired.len()
                    && own
                        .older
                        .iter()
                        .zip(own.older.iter().skip(1).chain(std::iter::once(&own.main)))
                        .all(|(old, next)| old.epoch() < next.epoch())
            })
    }
}

fn push_history(history: &mut Vec<MembersName>, name: MembersName) {
    if history.len() == MOST_HISTORY {
        history.remove(0);
    }
    history.push(name);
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

pub(crate) fn write_list<T>(
    writer: Writer,
    list: &[T],
    write: impl Fn(Writer, &T) -> Writer,
) -> Writer {
    let count = u16::try_from(list.len()).expect("the list length was checked");
    list.iter().fold(writer.add(&count.to_be_bytes()), write)
}
