use std::net::SocketAddr;

use essorun_connection::{Frame, Kind, Role, login::WordCheck};
use essorun_core::{
    devices::{DeviceList, Kind as MemberKind, Known},
    id::Id,
    keys::DeviceKeys,
    members::Change,
    name::Name,
    recovery::RecoveryKey,
};
use zeroize::Zeroizing;

use super::{
    Computer, Error,
    vault::{Pending, Profile, decode_change},
    wire::{self, Links},
};

/// Which list a computer is preparing.
pub enum StartMode<'a> {
    First,
    Again,
    WithWords(&'a str),
}

/// The words stay in memory while the user saves and checks them.
pub struct RecoveryCheck {
    key: RecoveryKey,
    check: WordCheck,
}

impl RecoveryCheck {
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            key: RecoveryKey::random(),
            check: WordCheck::new()?,
        })
    }

    pub fn words(&self) -> Zeroizing<String> {
        self.key.to_secret_words()
    }

    pub fn positions(&self) -> [usize; 3] {
        self.check.positions()
    }

    pub fn matches(&self, answers: [&str; 3]) -> bool {
        self.check.matches(&self.key, answers)
    }

    pub fn check(self, answers: [&str; 3]) -> Result<CheckedRecovery, Error> {
        if !self.matches(answers) {
            return Err(Error::WrongCheck);
        }
        Ok(CheckedRecovery(self.key))
    }
}

pub struct CheckedRecovery(pub(super) RecoveryKey);

pub struct StartDraft {
    recovery: RecoveryCheck,
    old: Option<DeviceList>,
    address: SocketAddr,
    known: Known,
    keys: DeviceKeys,
    source_complete: bool,
}

impl StartDraft {
    pub fn words(&self) -> Zeroizing<String> {
        self.recovery.words()
    }

    pub fn positions(&self) -> [usize; 3] {
        self.recovery.positions()
    }

    pub fn matches(&self, answers: [&str; 3]) -> bool {
        self.recovery.matches(answers)
    }

    /// Whether all keys and names expected from the previous list were available.
    pub fn source_complete(&self) -> bool {
        self.source_complete
    }

    pub fn check(self, answers: [&str; 3]) -> Result<CheckedStart, Error> {
        let words = self.recovery.check(answers)?;
        let change = match &self.old {
            Some(list) => list.start_again(&self.known, &self.keys.signing, &words.0)?,
            None => DeviceList::start(&self.known, &self.keys.signing, &words.0)?,
        };
        let approval_words = wire::approval_words(&change);
        let first = self.old.is_none();
        let locally = change.letter_for(self.keys.id().signer);
        let view = essorun_core::members::ServerView {
            links: vec![change.link().to_bytes()],
            letter: locally,
            copy: Some(change.copy()),
            ..Default::default()
        };
        // Keep the older main keys even if the server races ahead, or is missing
        // the copy for the first link by the time the computer reconnects.
        let list = DeviceList::started(&change, self.old.as_ref(), &self.keys, &view)?.list;
        let candidate = Profile::new(self.address, self.known.id, &self.keys, &list);
        Ok(CheckedStart {
            candidate,
            first,
            change,
            approval_words,
        })
    }
}

pub struct CheckedStart {
    candidate: Profile,
    first: bool,
    change: Change,
    approval_words: String,
}

impl CheckedStart {
    pub fn approval_words(&self) -> &str {
        &self.approval_words
    }
}

pub struct WaitingStart {
    pub address: SocketAddr,
    pub first: bool,
    pub approval_words: String,
}

impl Computer {
    pub async fn prepare_start(
        &self,
        address: SocketAddr,
        name: Name,
        mode: StartMode<'_>,
    ) -> Result<StartDraft, Error> {
        self.check_no_pending()?;
        let active = self.vault.state.active.as_ref();
        let old = match mode {
            StartMode::First if active.is_some() => return Err(Error::AlreadySetUp),
            StartMode::First => None,
            StartMode::Again => {
                let profile = active.ok_or(Error::NotSetUp)?;
                if profile.address != address {
                    return Err(Error::OtherServer);
                }
                Some(profile.list()?)
            }
            StartMode::WithWords(text) => {
                if active.is_some_and(|profile| profile.address != address) {
                    return Err(Error::OtherServer);
                }
                let words = RecoveryKey::from_words(text)?;
                let mut peer = wire::connect(address, &words.signing()).await?;
                if peer.role() != Role::Words {
                    return Err(Error::WrongRecovery);
                }
                let saved = wire::words_state(&mut peer).await?;
                Some(saved.restore(&words)?)
            }
        };
        let source_complete = old.as_ref().is_none_or(DeviceList::is_complete);
        let keys = DeviceKeys::random();
        let known = Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Computer,
            name,
        };
        Ok(StartDraft {
            recovery: RecoveryCheck::new()?,
            old,
            address,
            known,
            keys,
            source_complete,
        })
    }

    pub fn waiting_start(&self) -> Result<Option<WaitingStart>, Error> {
        let Some(Pending::Start {
            candidate,
            change,
            first,
        }) = &self.vault.state.pending
        else {
            return Ok(None);
        };
        Ok(Some(WaitingStart {
            address: candidate.address,
            first: *first,
            approval_words: wire::approval_words(&decode_change(change)?),
        }))
    }

    pub async fn start(&mut self, start: CheckedStart) -> Result<(), Error> {
        self.check_no_pending()?;
        let mut peer =
            wire::connect(start.candidate.address, &start.candidate.keys()?.signing).await?;
        wire::begin(&mut peer, start.first).await?;
        let mut next = self.vault.state.clone();
        next.pending = Some(Pending::Start {
            candidate: start.candidate,
            change: start.change.to_bytes(),
            first: start.first,
        });
        self.vault.save(next)?;
        self.send_start(peer, start.change).await
    }

    /// Check the exact signed proposal that was saved before it was sent.
    /// A false reply means the server did not show it on this connection.
    pub async fn check_start(&mut self) -> Result<bool, Error> {
        let Some(Pending::Start {
            candidate, change, ..
        }) = &self.vault.state.pending
        else {
            return Ok(false);
        };
        let (candidate, change) = (candidate.clone(), decode_change(change)?);
        let keys = candidate.keys()?;
        let mut peer = wire::connect(candidate.address, &keys.signing).await?;
        if !matches!(peer.role(), Role::Device | Role::Removed) {
            return Ok(false);
        }
        let links = Links::read(&mut peer, 0).await?;
        // Never replace an active local identity based on an unsigned role.
        let list = candidate.list()?;
        if list.members().name() != change.link().name() {
            return Err(Error::LockedFile);
        }
        let followed = list.follow(&keys, &links.view(), Some(&change))?;
        let removed = followed.removed_by.is_some();
        if !removed && peer.role() != Role::Device {
            return Err(Error::Protocol);
        }
        let mut candidate = candidate;
        candidate.set_list(&followed.list);
        let mut next = self.vault.state.clone();
        next.active = Some(candidate);
        next.pending = None;
        self.vault
            .save(next)
            .map_err(|error| Error::SavedRemotely(Box::new(error)))?;
        if removed {
            Err(Error::Removed)
        } else {
            Ok(true)
        }
    }

    /// Explicitly submit the saved, already checked proposal after a lost reply.
    /// The caller should show the same six words again before calling this.
    pub async fn resume_start(&mut self) -> Result<(), Error> {
        if self.check_start().await? {
            return Ok(());
        }
        let Some(Pending::Start {
            candidate,
            change,
            first,
        }) = &self.vault.state.pending
        else {
            return Err(Error::NotSetUp);
        };
        let change = decode_change(change)?;
        let mut peer = wire::connect(candidate.address, &candidate.keys()?.signing).await?;
        wire::begin(&mut peer, *first).await?;
        self.send_start(peer, change).await
    }

    fn clear_start(&mut self) -> Result<(), Error> {
        let mut next = self.vault.state.clone();
        next.pending = None;
        self.vault.save(next)
    }

    async fn send_start(
        &mut self,
        peer: essorun_connection::Client,
        change: Change,
    ) -> Result<(), Error> {
        let mut peer = peer;
        let sent = wire::write(&mut peer, Frame::new(Kind::Start, change.to_bytes())).await;
        drop(peer);
        if matches!(sent, Err(Error::Server(problem)) if problem != essorun_connection::Problem::Storage)
        {
            self.clear_start()?;
            return sent;
        }
        match self.check_start().await {
            Ok(true) => Ok(()),
            Ok(false) => sent.and(Err(Error::Uncertain(Box::new(Error::Protocol)))),
            Err(error @ (Error::Removed | Error::SavedRemotely(_))) => Err(error),
            Err(error) => Err(Error::Uncertain(Box::new(error))),
        }
    }

    pub(super) fn check_no_pending(&self) -> Result<(), Error> {
        match self.vault.state.pending {
            Some(Pending::Start { .. } | Pending::Join(_)) => Err(Error::PendingStart),
            Some(Pending::Edit { .. }) => Err(Error::PendingEdit),
            None => Ok(()),
        }
    }
}
