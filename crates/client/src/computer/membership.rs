use std::collections::{HashMap, HashSet};

use essorun_connection::{Client, Fields, Frame, Kind, Page, Role};
use essorun_core::{
    CannotLock, Refused,
    address::ServerAddress,
    devices::{Agreement, DeviceList, Edit, Kind as MemberKind},
    id::Id,
    keys::{DeviceKeys, Signer},
    members::{Change, ChangeStatus, MembersName},
    name::Name,
};

use super::{
    CheckedRecovery, Computer, Error,
    vault::{Pending, Purpose, decode_change},
    wire::{self, Links},
};

/// Names and roles come from the verified list. Online status is the server's
/// report at the time of this request. A confirmation is signed by its member.
#[derive(Clone, Debug)]
pub struct Member {
    pub id: Id,
    pub name: Name,
    pub kind: MemberKind,
    pub online: bool,
    pub confirmed: bool,
    pub added_by: Option<Name>,
    pub new: bool,
}

#[derive(Debug)]
pub struct Membership {
    pub machines: Vec<Member>,
    pub former_machines: Vec<Member>,
    pub devices: Vec<Member>,
    pub keys_complete: bool,
    pub recovery_uses: Vec<essorun_core::members::LetIn>,
    list: MembersName,
    number: u64,
}

impl Membership {
    pub fn version(&self) -> u64 {
        self.number
    }
}

pub struct Removal {
    pub member: Member,
    pub added: Vec<Member>,
    pub needs_words: bool,
    target: Signer,
    list: MembersName,
}

#[derive(Debug)]
pub enum EditOutcome {
    Added {
        words: String,
    },
    Removed {
        name: Name,
    },
    WelcomeUncertain {
        words: String,
        name: Name,
        confirmed: Option<bool>,
        error: Error,
    },
    NewWords,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingEdit {
    Add,
    Remove,
    NewWords,
}

pub(super) struct Current {
    pub peer: Client,
    pub list: DeviceList,
    pub keys: DeviceKeys,
    pub id: Id,
    pub address_generation: u64,
    pub recovery_uses: Vec<essorun_core::members::LetIn>,
}

enum Follow {
    Login { mutation: bool },
    Connected,
}

impl Computer {
    pub(super) async fn current(&mut self) -> Result<Current, Error> {
        self.follow_membership(None, true).await
    }

    pub(super) async fn read_current(&mut self) -> Result<Current, Error> {
        self.vault.reload()?;
        self.follow_membership(None, false).await
    }

    pub(super) async fn current_at(&mut self, address: &ServerAddress) -> Result<Current, Error> {
        self.follow_membership(Some(address), true).await
    }

    async fn follow_membership(
        &mut self,
        address: Option<&ServerAddress>,
        mutation: bool,
    ) -> Result<Current, Error> {
        let profile = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        if profile.blocked {
            return Err(Error::DifferentList);
        }
        let peer = wire::connect(
            address.unwrap_or(&profile.address),
            &profile.keys()?.signing,
        )
        .await?;
        self.follow_on(peer, Follow::Login { mutation }).await
    }

    pub(super) async fn refresh_current(&mut self, current: Current) -> Result<Current, Error> {
        self.vault.reload()?;
        let active = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        if active.id != current.id
            || active.address_generation != current.address_generation
            || active
                .address
                .keys()
                .is_none_or(|(pin, _)| *pin != current.peer.server_key())
        {
            return Err(Error::StaleReview);
        }
        let previous = current.list.members().to_bytes();
        let after = current.list.number().saturating_sub(1);
        let refreshed = self.follow_on(current.peer, Follow::Connected).await?;
        if refreshed.list.links(after).first() != Some(&previous) {
            return Err(Error::DifferentList);
        }
        Ok(refreshed)
    }

    pub(super) fn save_door(
        &mut self,
        id: &Id,
        generation: u64,
        peer: &Client,
    ) -> Result<(), Error> {
        let Some(door) = peer.door_update() else {
            return Ok(());
        };
        self.vault.reload()?;
        let mut next = self.vault.state.clone();
        let profile = next
            .active
            .as_mut()
            .filter(|profile| {
                &profile.id == id
                    && profile.address_generation == generation
                    && profile
                        .address
                        .keys()
                        .is_some_and(|(pin, _)| *pin == peer.server_key())
            })
            .ok_or(Error::StaleReview)?;
        if door.revision > profile.door_revision {
            profile.address = door.apply(&profile.address)?;
            profile.door_revision = door.revision;
            self.vault.observe(next)?;
        }
        Ok(())
    }

    async fn follow_on(&mut self, mut peer: Client, follow: Follow) -> Result<Current, Error> {
        let mutation = matches!(follow, Follow::Login { mutation: true });
        let profile = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        if profile.blocked {
            return Err(Error::DifferentList);
        }
        let (id, keys, list) = (profile.id.clone(), profile.keys()?, profile.list()?);
        let address_generation = profile.address_generation;
        if !matches!(peer.role(), Role::Device | Role::Removed) {
            // A backup may predate this computer. The login role alone does
            // not prove that the computer was removed.
            return Err(Error::UnknownComputer);
        }
        let own = match &self.vault.state.pending {
            Some(Pending::Edit { change, .. }) => Some(decode_change(change)?),
            _ => None,
        };
        let links = Links::read(&mut peer, list.number().saturating_sub(1)).await?;
        let followed = match list.follow(&keys, &links.view(), own.as_ref()) {
            Ok(followed) => followed,
            Err(Refused::Older) => return Err(Error::OlderList),
            Err(Refused::OtherMembers) => {
                let mut next = self.vault.state.clone();
                next.active.as_mut().expect("active profile").blocked = true;
                if mutation {
                    self.vault.save(next)?;
                } else {
                    self.vault.observe(next)?;
                }
                return Err(Error::DifferentList);
            }
            Err(error) => return Err(error.into()),
        };
        let changed = followed.list != list;
        let door = peer.door_update().filter(|door| {
            if followed.removed_by.is_some() {
                return false;
            }
            match follow {
                // A restored server can have an earlier door revision. Take
                // the fresh answer after checking the signed list. The vault
                // revision still protects concurrent local changes.
                Follow::Login { .. } => {
                    door.revision != profile.door_revision
                        || profile
                            .address
                            .keys()
                            .is_some_and(|(_, key)| *key != door.key)
                }
                Follow::Connected => door.revision > profile.door_revision,
            }
        });
        if changed || door.is_some() {
            let mut next = self.vault.state.clone();
            let profile = next.active.as_mut().expect("active profile");
            if changed {
                profile.set_list(&followed.list);
            }
            if let Some(door) = door {
                profile.address = door.apply(&profile.address)?;
                profile.door_revision = door.revision;
            }
            if mutation {
                self.vault.save(next)?;
            } else {
                self.vault.observe(next)?;
            }
        }
        if followed.removed_by.is_some() {
            return Err(Error::Removed);
        }
        if peer.role() != Role::Device {
            return Err(Error::DifferentList);
        }
        let list = followed.list;
        Ok(Current {
            peer,
            list,
            keys,
            id,
            address_generation,
            recovery_uses: followed.let_ins,
        })
    }

    pub async fn members(&mut self) -> Result<Membership, Error> {
        self.read_members(false).await
    }

    pub async fn members_with_former(&mut self) -> Result<Membership, Error> {
        self.read_members(true).await
    }

    async fn read_members(&mut self, include_former: bool) -> Result<Membership, Error> {
        self.vault.reload()?;
        let Current {
            mut peer,
            list,
            keys,
            id,
            recovery_uses,
            ..
        } = self.read_current().await?;
        let body = list.confirm(&id, &keys.signing);
        if !wire::ask(&mut peer, Frame::new(Kind::Confirm, body), Kind::Ok)
            .await?
            .is_empty()
        {
            return Err(Error::Protocol);
        }
        let confirmed = confirmations(&mut peer, &list).await?;
        let online = wire::ask(&mut peer, Frame::empty(Kind::Presence), Kind::Data).await?;
        let mut fields = Fields::new(&online);
        if fields.array::<32>()? != list.members().name().to_bytes() {
            return Err(Error::ListChanged);
        }
        let mut present = HashSet::new();
        while !fields.rest().is_empty() {
            present.insert(fields.id()?);
        }
        let shown = self
            .vault
            .state
            .active
            .as_ref()
            .expect("active profile")
            .shown;
        let mut machines = Vec::new();
        let mut devices = Vec::new();
        let mut names = HashMap::new();
        let mut additions = HashMap::new();
        for entry in list
            .members()
            .devices()
            .iter()
            .chain(list.members().machines())
        {
            names.insert(entry.device.signer, list.name_of(entry));
        }
        for change in list.changes_since(0) {
            names.insert(change.by.device.signer, change.by.name);
            for member in change.added {
                names.insert(member.device.signer, member.name);
                additions.insert(member.id, change.number);
            }
        }
        for (index, group, out) in [
            (0, list.members().machines(), &mut machines),
            (1, list.members().devices(), &mut devices),
        ] {
            for entry in group {
                let number = additions.get(&entry.id).copied().unwrap_or(1);
                out.push((
                    number,
                    Member {
                        id: entry.id.clone(),
                        name: list.name_of(entry),
                        kind: entry.kind,
                        online: present.contains(&entry.id),
                        confirmed: confirmed.contains(&entry.id),
                        added_by: names.get(&entry.added_by).cloned(),
                        new: number > shown[index],
                    },
                ));
            }
            out.sort_by(|(a_num, a), (b_num, b)| {
                b.new
                    .cmp(&a.new)
                    .then_with(|| {
                        if a.new && b.new {
                            b_num.cmp(a_num)
                        } else {
                            std::cmp::Ordering::Equal
                        }
                    })
                    .then_with(|| a.name.as_str().cmp(b.name.as_str()))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        let mut former_machines = Vec::new();
        if include_former {
            for entry in list.former_machines() {
                let frame = Frame::new(Kind::Inventory, entry.id.as_str().as_bytes().to_vec());
                let data = wire::ask(&mut peer, frame, Kind::Data).await?;
                if Page::read(&data)?.next_row()?.is_some() {
                    former_machines.push(Member {
                        id: entry.id.clone(),
                        name: list.name_of(entry),
                        kind: MemberKind::Machine,
                        online: false,
                        confirmed: false,
                        added_by: list.adder_name(entry),
                        new: false,
                    });
                }
            }
            former_machines
                .sort_by(|a, b| a.name.as_str().cmp(b.name.as_str()).then(a.id.cmp(&b.id)));
        }
        Ok(Membership {
            former_machines,
            machines: machines.into_iter().map(|(_, row)| row).collect(),
            devices: devices.into_iter().map(|(_, row)| row).collect(),
            keys_complete: list.is_complete(),
            recovery_uses: recovery_uses
                .into_iter()
                .filter(|record| {
                    !self
                        .vault
                        .state
                        .active
                        .as_ref()
                        .is_some_and(|profile| profile.recovery_notices.contains(&notice(record)))
                })
                .collect(),
            list: list.members().name(),
            number: list.number(),
        })
    }

    /// The caller has shown this snapshot's machines or devices to the user.
    pub fn mark_shown(&mut self, snapshot: &Membership, machines: bool) -> Result<(), Error> {
        self.vault.reload()?;
        let mut next = self.vault.state.clone();
        let profile = next.active.as_mut().ok_or(Error::NotSetUp)?;
        if profile.list()?.members().name() != snapshot.list {
            return Err(Error::StaleReview);
        }
        let cursor = &mut profile.shown[usize::from(!machines)];
        let newer = *cursor < snapshot.number;
        *cursor = (*cursor).max(snapshot.number);
        let before = profile.recovery_notices.len();
        for record in &snapshot.recovery_uses {
            let item = notice(record);
            if !profile.recovery_notices.contains(&item) {
                profile.recovery_notices.push(item);
            }
        }
        if newer || profile.recovery_notices.len() != before {
            self.vault.observe(next)?;
        }
        Ok(())
    }

    pub async fn review_removal(&mut self, name: &str) -> Result<Removal, Error> {
        let snapshot = self.members().await?;
        self.check_no_pending()?;
        let profile = self.vault.state.active.as_ref().expect("active profile");
        let list = profile.list()?;
        if list.members().name() != snapshot.list {
            return Err(Error::StaleReview);
        }
        let mut rows = snapshot.devices.iter().chain(&snapshot.machines);
        let selected = match rows.clone().find(|row| row.id.as_str() == name) {
            Some(row) => row,
            None => {
                let mut matches = rows.filter(|row| row.name.as_str() == name);
                let first = matches.next().ok_or(Error::NoSuchMember)?;
                if matches.next().is_some() {
                    return Err(Error::AmbiguousMember);
                }
                first
            }
        };
        let entries = list
            .members()
            .devices()
            .iter()
            .chain(list.members().machines());
        let target = entries
            .clone()
            .find(|m| m.id == selected.id)
            .expect("same list")
            .device
            .signer;
        let descendants = list.added_by(target);
        rows = snapshot.devices.iter().chain(&snapshot.machines);
        let added = rows
            .filter(|row| descendants.iter().any(|entry| row.id == entry.id))
            .cloned()
            .collect();
        let needs_words = match list.change(
            &profile.keys()?.signing,
            Edit::Remove {
                signers: &[target],
                words: None,
            },
        ) {
            Ok(_) => false,
            Err(CannotLock::WordsNeeded) => true,
            Err(error) => return Err(error.into()),
        };
        Ok(Removal {
            member: selected.clone(),
            added,
            needs_words,
            target,
            list: snapshot.list,
        })
    }

    pub async fn remove(
        &mut self,
        removal: Removal,
        words: Option<CheckedRecovery>,
    ) -> Result<EditOutcome, Error> {
        let purpose = Purpose::Remove {
            name: removal.member.name,
            new_words: words.is_some(),
        };
        let before = |error| purpose.not_applied(error);
        let _mutation = self.vault.mutation().map_err(before)?;
        self.check_no_pending().map_err(before)?;
        let current = self.current().await.map_err(before)?;
        if current.list.members().name() != removal.list {
            return Err(before(Error::StaleReview));
        }
        let change = current
            .list
            .change(
                &current.keys.signing,
                Edit::Remove {
                    signers: &[removal.target],
                    words: words.as_ref().map(|words| &words.0),
                },
            )
            .map_err(|error| before(error.into()))?;
        self.submit(current, change, purpose).await
    }

    pub async fn new_words(&mut self, words: CheckedRecovery) -> Result<EditOutcome, Error> {
        let before = |error| Purpose::Words.not_applied(error);
        let _mutation = self.vault.mutation().map_err(before)?;
        self.check_no_pending().map_err(before)?;
        let current = self.current().await.map_err(before)?;
        let change = current
            .list
            .change(&current.keys.signing, Edit::NewWords(&words.0))
            .map_err(|error| before(error.into()))?;
        self.submit(current, change, Purpose::Words).await
    }

    pub fn pending_edit(&self) -> Option<(PendingEdit, Option<&Name>)> {
        let Some(Pending::Edit { purpose, .. }) = &self.vault.state.pending else {
            return None;
        };
        Some(match purpose {
            Purpose::Add { name, .. } => (PendingEdit::Add, Some(name)),
            Purpose::Remove { name, .. } => (PendingEdit::Remove, Some(name)),
            Purpose::Words => (PendingEdit::NewWords, None),
        })
    }

    /// Verify a saved mutation. With explicit permission, resend exactly the
    /// same signed change if it is still pending, or finish a published pairing.
    /// No call to this method creates another change.
    pub async fn check_edit(&mut self, resume: bool) -> Result<Option<EditOutcome>, Error> {
        let _mutation = self.vault.mutation()?;
        let Some(Pending::Edit { change, purpose }) = self.vault.state.pending.clone() else {
            return Ok(None);
        };
        let change = decode_change(&change)?;
        let current = self.current().await?;
        match change.status(&current.list) {
            ChangeStatus::Accepted => {
                if let Purpose::Add {
                    words, delivered, ..
                } = &purpose
                {
                    if *delivered {
                        return Ok(Some(EditOutcome::Added {
                            words: words.clone(),
                        }));
                    }
                    if !resume {
                        return Ok(None);
                    }
                }
                self.finish_edit(current, &change, purpose).await.map(Some)
            }
            ChangeStatus::Different => Err(purpose.discarded()),
            ChangeStatus::Pending if resume => self
                .send_edit(current, change, purpose, true)
                .await
                .map(Some),
            ChangeStatus::Pending => Ok(None),
        }
    }

    pub(super) async fn submit(
        &mut self,
        current: Current,
        change: Change,
        purpose: Purpose,
    ) -> Result<EditOutcome, Error> {
        let mut next = self.vault.state.clone();
        next.pending = Some(Pending::Edit {
            change: change.to_bytes(),
            purpose: purpose.clone(),
        });
        self.vault
            .save(next)
            .map_err(|error| purpose.not_applied(error))?;
        self.send_edit(current, change, purpose, false).await
    }

    async fn send_edit(
        &mut self,
        mut current: Current,
        change: Change,
        purpose: Purpose,
        may_have_arrived: bool,
    ) -> Result<EditOutcome, Error> {
        let sent = wire::write(
            &mut current.peer,
            Frame::new(Kind::Change, change.to_bytes()),
        )
        .await;
        drop(current);
        let current = self.current().await;
        let current = match current {
            Ok(current) => current,
            Err(error) => return Err(Error::Uncertain(Box::new(error))),
        };
        match change.status(&current.list) {
            ChangeStatus::Accepted => self.finish_edit(current, &change, purpose).await,
            ChangeStatus::Different => Err(purpose.discarded()),
            ChangeStatus::Pending => match sent {
                // Storage failures and a missing outcome leave the saved request
                // for resolution, even if the server still shows the old list.
                Err(Error::Server(problem))
                    if !matches!(problem, essorun_connection::Problem::Storage) =>
                {
                    let error = Error::Server(problem);
                    if may_have_arrived {
                        Err(Error::Uncertain(Box::new(error)))
                    } else {
                        Err(purpose.not_applied(error))
                    }
                }
                Err(error) => Err(error),
                Ok(()) => Err(Error::Uncertain(Box::new(Error::Protocol))),
            },
        }
    }

    async fn finish_edit(
        &mut self,
        mut current: Current,
        change: &Change,
        purpose: Purpose,
    ) -> Result<EditOutcome, Error> {
        let result = match purpose {
            Purpose::Add {
                name,
                slot,
                welcome,
                words,
                member,
                delivered,
            } => {
                if delivered {
                    return Ok(EditOutcome::Added { words });
                }
                // Older saved plans did not keep the ID separately.
                let member = member.or_else(|| {
                    let number = change.link().number();
                    current
                        .list
                        .changes_since(number - 1)
                        .into_iter()
                        .find(|row| row.number == number)?
                        .added
                        .into_iter()
                        .next()
                        .map(|one| one.id)
                });
                let mut frame = slot.as_str().as_bytes().to_vec();
                frame.extend(welcome);
                match wire::write(&mut current.peer, Frame::new(Kind::PairWelcome, frame)).await {
                    Ok(()) => {
                        let mut next = self.vault.state.clone();
                        if let Some(Pending::Edit {
                            purpose: Purpose::Add { delivered, .. },
                            ..
                        }) = &mut next.pending
                        {
                            *delivered = true;
                        }
                        if let Err(error) = self.vault.save(next) {
                            return Ok(EditOutcome::WelcomeUncertain {
                                words,
                                name,
                                confirmed: None,
                                error,
                            });
                        }
                        EditOutcome::Added { words }
                    }
                    Err(error) => {
                        let confirmed = match (member, self.current().await) {
                            (Some(id), Ok(mut newest)) => {
                                confirmations(&mut newest.peer, &newest.list)
                                    .await
                                    .ok()
                                    .map(|ids| ids.contains(&id))
                            }
                            _ => None,
                        };
                        EditOutcome::WelcomeUncertain {
                            words,
                            name,
                            confirmed,
                            error,
                        }
                    }
                }
            }
            Purpose::Remove { name, .. } => EditOutcome::Removed { name },
            Purpose::Words => EditOutcome::NewWords,
        };
        Ok(result)
    }

    /// The caller displayed the accepted edit. Keep the receipt on disk until
    /// that point so an interrupted caller can present the same result.
    pub fn acknowledge_edit(&mut self, outcome: &EditOutcome) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        let Some(Pending::Edit { change, purpose }) = &self.vault.state.pending else {
            return Err(Error::StaleReview);
        };
        let matches = match (purpose, outcome) {
            (
                Purpose::Add {
                    words,
                    delivered: true,
                    ..
                },
                EditOutcome::Added { words: shown },
            ) => words == shown,
            (
                Purpose::Add { words, .. },
                EditOutcome::WelcomeUncertain {
                    words: shown,
                    confirmed: Some(true),
                    ..
                },
            ) => words == shown,
            (Purpose::Remove { name, .. }, EditOutcome::Removed { name: shown }) => name == shown,
            (Purpose::Words, EditOutcome::NewWords) => true,
            _ => false,
        };
        let list = self
            .vault
            .state
            .active
            .as_ref()
            .ok_or(Error::NotSetUp)?
            .list()?;
        if !matches || decode_change(change)?.status(&list) != ChangeStatus::Accepted {
            return Err(Error::StaleReview);
        }
        let mut next = self.vault.state.clone();
        next.pending = None;
        self.vault.save(next)
    }
}

impl Purpose {
    fn not_applied(&self, error: Error) -> Error {
        match self {
            Self::Words
            | Self::Remove {
                new_words: true, ..
            } => Error::WordsNotApplied(Box::new(error)),
            _ => error,
        }
    }

    fn discarded(&self) -> Error {
        match self {
            Self::Words
            | Self::Remove {
                new_words: true, ..
            } => Error::WordsDiscarded,
            _ => Error::ListChanged,
        }
    }
}

async fn confirmations(peer: &mut Client, list: &DeviceList) -> Result<HashSet<Id>, Error> {
    let bytes = wire::ask(peer, Frame::empty(Kind::Confirmations), Kind::Data).await?;
    let mut page = Page::read(&bytes)?;
    if page.more {
        return Err(Error::Protocol);
    }
    let mut confirmed = HashSet::new();
    while let Some(row) = page.next_row()? {
        if let Ok((id, Agreement::Same)) = list.check_confirmation(row) {
            confirmed.insert(id);
        }
    }
    Ok(confirmed)
}

fn notice(record: &essorun_core::members::LetIn) -> (Id, [u8; 32], u64) {
    (record.id.clone(), record.signer.to_bytes(), record.number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_connection::{Reader, State, write};
    use essorun_core::address::ServerAddress;
    use essorun_server::{Config, Server};
    use std::{fs::Permissions, os::unix::fs::PermissionsExt, path::Path};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::{TcpListener, TcpStream, UnixStream},
    };

    // Dial a relay but sign for the real server. Cut immediately before a
    // request, or after the real server has handled it and sent a reply.
    async fn cut(
        folder: &Path,
        address: &ServerAddress,
        signing: &essorun_core::keys::SigningKey,
        before: Option<Kind>,
    ) -> Client {
        let relay = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let relay_address = relay.local_addr().unwrap();
        let backend = address.socket().unwrap();
        let folder = folder.to_owned();
        tokio::spawn(async move {
            let (client, _) = relay.accept().await.unwrap();
            let _ = essorun_server::test_frames::relay(&folder, client, backend, async move |client, server| {
            let (from_client, mut to_client) = client.into_split();
            let (from_server, mut to_server) = server.into_split();
            let mut from_client = Reader::new(from_client);
            let mut from_server = Reader::new(from_server);
            tokio::select! {
                _ = async {
                    while let Ok(frame) = from_client.read(State::Member).await {
                        if before == Some(frame.kind) || write(&mut to_server, &frame).await.is_err() {
                            break;
                        }
                    }
                } => {},
                _ = async {
                    while let Ok(frame) = from_server.read(State::Member).await {
                        if frame.kind.is_reply() {
                            assert_eq!(frame.kind, Kind::Ok);
                            break;
                        }
                        if write(&mut to_client, &frame).await.is_err() {
                            break;
                        }
                    }
                } => {},
            }
            }).await;
        });
        let stream = TcpStream::connect(relay_address).await.unwrap();
        Client::authenticate(stream, address, signing)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn interrupted_membership_writes_keep_the_words_and_do_not_repeat_the_change() {
        tokio::time::timeout(std::time::Duration::from_secs(90), check_interruptions())
            .await
            .unwrap();
    }

    #[test]
    #[ignore = "started by the membership test"]
    fn checkpoint_writer() {
        let Some(folder) = std::env::var_os("ESSORUN_TEST_CHECKPOINT_WRITER") else {
            return;
        };
        let folder = std::path::PathBuf::from(folder);
        #[cfg(target_os = "macos")]
        let _scope = super::super::use_test_keychain(std::path::Path::new(
            &std::env::var_os("ESSORUN_TEST_CHECKPOINT_KEYCHAIN").expect("test keychain path"),
        ));
        let mut reader = Computer::open(&folder).unwrap();
        let (machine, session) = (Id::random(), Id::random());
        for number in 1_u64.. {
            reader
                .remember(
                    &machine,
                    &session,
                    super::super::SeenSession {
                        entries: [(number, [17; 32])].into(),
                        state: None,
                    },
                )
                .unwrap();
            if number <= 2 {
                std::fs::write(folder.join("reader-ready"), b"").unwrap();
            }
            if folder.join("reader-stop").exists() {
                break;
            }
            // Leave the vault unlocked for at least one 25 ms lock retry.
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    async fn check_interruptions() {
        let root = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        #[cfg(target_os = "macos")]
        let keychain = super::super::TestKeychain::new(root.path()).unwrap();
        #[cfg(target_os = "macos")]
        let _scope = super::super::use_test_keychain(keychain.path());
        let folder = root.path().join("server");
        let server = Server::bind(Config::for_tests(&folder)).await.unwrap();
        let address = server.address().unwrap();
        let running = tokio::spawn(server.run());
        let admin = UnixStream::connect(folder.join("server.sock"))
            .await
            .unwrap();
        let mut admin = BufReader::new(admin);
        admin.get_mut().write_all(b"first-start\n").await.unwrap();
        let mut line = String::new();
        admin.read_line(&mut line).await.unwrap();
        line.clear();
        admin.read_line(&mut line).await.unwrap();
        let code = essorun_core::pairing::StartCode::from_text(
            line.trim().strip_prefix("Start code: ").unwrap(),
        )
        .unwrap();
        line.clear();
        admin.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("Waiting for a device"));
        let owner_folder = root.path().join("owner");
        let mut owner = Computer::open(&owner_folder).unwrap();
        let draft = owner
            .prepare_start(
                &address,
                Name::new("Owner").unwrap(),
                super::super::StartMode::First,
                &code,
            )
            .await
            .unwrap();
        let words = draft.words();
        let answers = draft
            .positions()
            .map(|pos| words.split_whitespace().nth(pos - 1).unwrap());
        let setup = draft.check(answers).unwrap();
        let (started, ()) = tokio::join!(owner.start(setup), async {
            for _ in 0..2 {
                line.clear();
                assert_ne!(admin.read_line(&mut line).await.unwrap(), 0);
            }
            admin.get_mut().write_all(b"yes\n").await.unwrap();
        });
        started.unwrap();

        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        #[cfg(target_os = "macos")]
        command.env("ESSORUN_TEST_CHECKPOINT_KEYCHAIN", keychain.path());
        let mut checkpoints = command
            .args([
                "--exact",
                "computer::membership::tests::checkpoint_writer",
                "--ignored",
            ])
            .env("ESSORUN_TEST_CHECKPOINT_WRITER", &owner_folder)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        while !owner_folder.join("reader-ready").exists() {
            assert!(checkpoints.try_wait().unwrap().is_none());
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        let mut guest = Computer::open(root.path().join("guest")).unwrap();
        let code = guest
            .offer_computer(&address, Name::new("Guest").unwrap())
            .await
            .unwrap();
        let mut waiting = Box::pin(guest.wait_for_computer());
        let offer = tokio::select! {
            offer = owner.read_offer(&code.code, MemberKind::Computer) => offer.unwrap(),
            _ = &mut waiting => panic!("the wait ended before there was an offer"),
        };
        let mut reader = Computer::open(&owner_folder).unwrap();
        let machine = Id::random();
        let session = Id::random();
        reader
            .remember(
                &machine,
                &session,
                super::super::SeenSession {
                    entries: [(1, [17; 32])].into(),
                    state: None,
                },
            )
            .unwrap();
        let reservation = owner.vault.mutation().unwrap();
        reader
            .remember(
                &machine,
                &session,
                super::super::SeenSession {
                    entries: [(2, [17; 32])].into(),
                    state: None,
                },
            )
            .unwrap();
        drop(reservation);
        assert_eq!(reader.recall(&machine, &session, 1..=2).unwrap().1, 2);
        let other_session = Id::random();
        let pairing = &reader.vault.state.active.as_ref().unwrap().id;
        let moved = reader
            .vault
            .folder
            .join(format!("seen.{pairing}.{machine}.{other_session}.head"));
        std::fs::copy(
            reader
                .vault
                .folder
                .join(format!("seen.{pairing}.{machine}.{session}.head")),
            &moved,
        )
        .unwrap();
        assert!(matches!(
            reader.recall(&machine, &other_session, 1..=2),
            Err(Error::LockedFile)
        ));
        std::fs::remove_file(moved).unwrap();
        let mut current = owner.current().await.unwrap();
        let (change, purpose) = offer.plan(&current).unwrap();
        let mut next = owner.vault.state.clone();
        next.pending = Some(Pending::Edit {
            change: change.to_bytes(),
            purpose: purpose.clone(),
        });
        owner.vault.save(next).unwrap();
        current.peer = cut(&folder, &address, &current.keys.signing, None).await;
        let sent = wire::write(
            &mut current.peer,
            Frame::new(Kind::Change, change.to_bytes()),
        )
        .await;
        assert!(matches!(sent, Err(Error::Uncertain(_))));
        drop(current);

        let mut current = owner.current().await.unwrap();
        assert_eq!(change.status(&current.list), ChangeStatus::Accepted);
        current.peer = cut(&folder, &address, &current.keys.signing, None).await;
        let lost = owner.finish_edit(current, &change, purpose).await.unwrap();
        let EditOutcome::WelcomeUncertain { words, .. } = lost else {
            panic!("the welcome reply was dropped");
        };
        let welcome = waiting.await.unwrap();
        assert_eq!(welcome.words(), words);

        running.abort();
        let _ = running.await;
        let server = Server::bind(Config::for_tests_on(&folder, address.socket().unwrap()))
            .await
            .unwrap();
        let running = tokio::spawn(server.run());
        let mut owner = Computer::open(&owner_folder).unwrap();
        let missing = owner.check_edit(true).await.unwrap().unwrap();
        assert!(matches!(&missing, EditOutcome::WelcomeUncertain {
            words: saved, confirmed: Some(false), error: Error::Server(essorun_connection::Problem::Missing), ..
        } if saved == &words));
        guest.join_computer(welcome).await.unwrap();
        let confirmed = owner.check_edit(true).await.unwrap().unwrap();
        assert!(matches!(&confirmed, EditOutcome::WelcomeUncertain {
            words: saved, confirmed: Some(true), ..
        } if saved == &words));
        owner.acknowledge_edit(&confirmed).unwrap();
        assert_eq!(owner.members().await.unwrap().devices.len(), 2);

        let mut current = owner.current().await.unwrap();
        let words = essorun_core::recovery::RecoveryKey::random();
        let change = current
            .list
            .change(&current.keys.signing, Edit::NewWords(&words))
            .unwrap();
        let rotated = change.link().number();
        current.peer = cut(&folder, &address, &current.keys.signing, None).await;
        assert!(matches!(
            owner.submit(current, change, Purpose::Words).await.unwrap(),
            EditOutcome::NewWords
        ));
        drop(owner);
        let mut owner = Computer::open(&owner_folder).unwrap();
        let receipt = owner.check_edit(false).await.unwrap().unwrap();
        assert!(matches!(receipt, EditOutcome::NewWords));
        owner.acknowledge_edit(&receipt).unwrap();
        assert_eq!(owner.members().await.unwrap().number, rotated);

        let mut joined = guest.current().await.unwrap();
        joined.peer = cut(&folder, &address, &joined.keys.signing, None).await;
        let confirm = joined.list.confirm(&joined.id, &joined.keys.signing);
        assert!(matches!(
            wire::write(&mut joined.peer, Frame::new(Kind::Confirm, confirm)).await,
            Err(Error::Uncertain(_))
        ));
        assert!(
            guest
                .members()
                .await
                .unwrap()
                .devices
                .iter()
                .any(|member| member.name.as_str() == "Guest" && member.confirmed)
        );

        let mut current = owner.current().await.unwrap();
        let change = current
            .list
            .change(
                &current.keys.signing,
                Edit::Remove {
                    signers: &[joined.keys.id().signer],
                    words: None,
                },
            )
            .unwrap();
        current.peer = cut(&folder, &address, &current.keys.signing, Some(Kind::Change)).await;
        let removed = owner
            .submit(
                current,
                change,
                Purpose::Remove {
                    name: Name::new("Guest").unwrap(),
                    new_words: false,
                },
            )
            .await;
        assert!(matches!(removed, Err(Error::Uncertain(_))));
        drop(owner);
        let mut owner = Computer::open(&owner_folder).unwrap();
        assert!(owner.check_edit(false).await.unwrap().is_none());
        let removed = owner.check_edit(true).await.unwrap().unwrap();
        assert!(matches!(&removed, EditOutcome::Removed { name } if name.as_str() == "Guest"));
        owner.acknowledge_edit(&removed).unwrap();
        let members = owner.members().await.unwrap();
        assert_eq!(members.number, rotated + 1);
        assert_eq!(members.devices.len(), 1);
        std::fs::write(owner_folder.join("reader-stop"), b"").unwrap();
        assert!(checkpoints.wait().await.unwrap().success());
        running.abort();
    }
}
