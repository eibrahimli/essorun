use std::collections::{HashMap, HashSet};

use essorun_connection::{Client, Fields, Frame, Kind, Page, Role};
use essorun_core::{
    CannotLock, Refused,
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
    pub devices: Vec<Member>,
    pub keys_complete: bool,
    pub recovery_uses: Vec<essorun_core::members::LetIn>,
    list: MembersName,
    number: u64,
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
    Added { words: String },
    Removed { name: Name },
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
    pub recovery_uses: Vec<essorun_core::members::LetIn>,
}

impl Computer {
    pub(super) async fn current(&mut self) -> Result<Current, Error> {
        let profile = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        if profile.blocked {
            return Err(Error::DifferentList);
        }
        let (id, keys, list) = (profile.id.clone(), profile.keys()?, profile.list()?);
        let mut peer = wire::connect(profile.address, &keys.signing).await?;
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
                self.vault.save(next)?;
                return Err(Error::DifferentList);
            }
            Err(error) => return Err(error.into()),
        };
        let changed = followed.list != list;
        if changed {
            let mut next = self.vault.state.clone();
            next.active
                .as_mut()
                .expect("active profile")
                .set_list(&followed.list);
            self.vault.save(next)?;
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
            recovery_uses: followed.let_ins,
        })
    }

    pub async fn members(&mut self) -> Result<Membership, Error> {
        let Current {
            mut peer,
            list,
            keys,
            id,
            recovery_uses,
        } = self.current().await?;
        let body = list.confirm(&id, &keys.signing);
        if !wire::ask(&mut peer, Frame::new(Kind::Confirm, body), Kind::Ok)
            .await?
            .is_empty()
        {
            return Err(Error::Protocol);
        }
        let bytes = wire::ask(&mut peer, Frame::empty(Kind::Confirmations), Kind::Data).await?;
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
        Ok(Membership {
            machines: machines.into_iter().map(|(_, row)| row).collect(),
            devices: devices.into_iter().map(|(_, row)| row).collect(),
            keys_complete: list.is_complete(),
            recovery_uses,
            list: list.members().name(),
            number: list.number(),
        })
    }

    /// The caller has shown this snapshot's machines or devices to the user.
    pub fn mark_shown(&mut self, snapshot: &Membership, machines: bool) -> Result<(), Error> {
        let mut next = self.vault.state.clone();
        let profile = next.active.as_mut().ok_or(Error::NotSetUp)?;
        if profile.list()?.members().name() != snapshot.list {
            return Err(Error::StaleReview);
        }
        let cursor = &mut profile.shown[usize::from(!machines)];
        if *cursor < snapshot.number {
            *cursor = snapshot.number;
            self.vault.save(next)?;
        }
        Ok(())
    }

    pub async fn review_removal(&mut self, name: &str) -> Result<Removal, Error> {
        self.check_no_pending()?;
        let snapshot = self.members().await?;
        let profile = self.vault.state.active.as_ref().expect("active profile");
        let list = profile.list()?;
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
        self.check_no_pending()?;
        let current = self.current().await?;
        if current.list.members().name() != removal.list {
            return Err(Error::StaleReview);
        }
        let change = current.list.change(
            &current.keys.signing,
            Edit::Remove {
                signers: &[removal.target],
                words: words.as_ref().map(|words| &words.0),
            },
        )?;
        self.submit(
            current,
            change,
            Purpose::Remove {
                name: removal.member.name,
                new_words: words.is_some(),
            },
        )
        .await
    }

    pub async fn new_words(&mut self, words: CheckedRecovery) -> Result<EditOutcome, Error> {
        self.check_no_pending()?;
        let current = self.current().await?;
        let change = current
            .list
            .change(&current.keys.signing, Edit::NewWords(&words.0))?;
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
        let Some(Pending::Edit { change, purpose }) = self.vault.state.pending.clone() else {
            return Ok(None);
        };
        let change = decode_change(&change)?;
        let current = self.current().await?;
        match change.status(&current.list) {
            ChangeStatus::Accepted => {
                if matches!(purpose, Purpose::Add { .. }) && !resume {
                    return Ok(None);
                }
                self.finish_edit(current, purpose).await.map(Some)
            }
            ChangeStatus::Different => {
                self.clear_edit()?;
                Err(purpose.discarded())
            }
            ChangeStatus::Pending if resume => {
                self.send_edit(current, change, purpose).await.map(Some)
            }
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
        self.vault.save(next)?;
        self.send_edit(current, change, purpose).await
    }

    async fn send_edit(
        &mut self,
        mut current: Current,
        change: Change,
        purpose: Purpose,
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
            ChangeStatus::Accepted => self.finish_edit(current, purpose).await,
            ChangeStatus::Different => {
                self.clear_edit()?;
                Err(purpose.discarded())
            }
            ChangeStatus::Pending => match sent {
                // Storage failures and a missing outcome leave the saved request
                // for resolution, even if the server still shows the old list.
                Err(Error::Server(problem))
                    if !matches!(problem, essorun_connection::Problem::Storage) =>
                {
                    self.clear_edit()?;
                    Err(Error::Server(problem))
                }
                Err(error) => Err(error),
                Ok(()) => Err(Error::Uncertain(Box::new(Error::Protocol))),
            },
        }
    }

    async fn finish_edit(
        &mut self,
        mut current: Current,
        purpose: Purpose,
    ) -> Result<EditOutcome, Error> {
        let result = match purpose {
            Purpose::Add {
                slot,
                welcome,
                words,
                ..
            } => {
                let mut frame = slot.as_str().as_bytes().to_vec();
                frame.extend(welcome);
                match wire::write(&mut current.peer, Frame::new(Kind::PairWelcome, frame)).await {
                    Ok(()) => EditOutcome::Added { words },
                    Err(Error::Server(essorun_connection::Problem::Missing)) => {
                        self.clear_edit()?;
                        return Err(Error::WelcomeExpired);
                    }
                    Err(error) => return Err(Error::WelcomePending(Box::new(error))),
                }
            }
            Purpose::Remove { name, .. } => EditOutcome::Removed { name },
            Purpose::Words => EditOutcome::NewWords,
        };
        self.clear_edit()
            .map_err(|error| Error::SavedRemotely(Box::new(error)))?;
        Ok(result)
    }

    fn clear_edit(&mut self) -> Result<(), Error> {
        let mut next = self.vault.state.clone();
        next.pending = None;
        self.vault.save(next)
    }
}

impl Purpose {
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
