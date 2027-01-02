use essorun_connection::{Frame, Kind, Role, login::WordCheck};
use essorun_core::{
    address::ServerAddress,
    devices::{DeviceList, Kind as MemberKind, Known, Parts},
    id::Id,
    keys::DeviceKeys,
    members::Change,
    name::Name,
    pairing::StartCode,
    recovery::RecoveryKey,
};
use zeroize::Zeroizing;

use super::{
    Computer, Error,
    vault::{Pending, Profile, Review, decode_change},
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
    address: ServerAddress,
    known: Known,
    keys: DeviceKeys,
    source_complete: bool,
    saved_history_preferred: bool,
    review: Review,
    proposer: essorun_connection::Client,
    code: StartCode,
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

    pub fn saved_history_preferred(&self) -> bool {
        self.saved_history_preferred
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
            review: self.review,
            proposer: self.proposer,
            code: self.code,
        })
    }
}

pub struct CheckedStart {
    candidate: Profile,
    first: bool,
    change: Change,
    approval_words: String,
    review: Review,
    proposer: essorun_connection::Client,
    code: StartCode,
}

impl CheckedStart {
    pub fn approval_words(&self) -> &str {
        &self.approval_words
    }
}

pub struct WaitingStart {
    pub address: ServerAddress,
    pub first: bool,
    pub approval_words: String,
}

impl Computer {
    /// What the saved settings already say about a start, without the server.
    /// Ask before the user looks for a start code.
    pub fn check_start_mode(
        &self,
        address: &ServerAddress,
        mode: &StartMode<'_>,
    ) -> Result<(), Error> {
        let active = self.address();
        // Agreeing to another address also drops a join that nobody used.
        if active.is_none_or(|old| old == address) || !self.disposable_join() {
            self.check_no_pending()?;
        }
        Self::check_start_profile(active, address, mode)
    }

    fn check_start_profile(
        active: Option<&ServerAddress>,
        address: &ServerAddress,
        mode: &StartMode<'_>,
    ) -> Result<(), Error> {
        match mode {
            StartMode::First if active.is_some_and(|old| old.same_server(address)) => {
                Err(Error::AlreadySetUp)
            }
            StartMode::Again if active.is_none() => Err(Error::NotSetUp),
            _ => Ok(()),
        }
    }

    pub async fn prepare_start(
        &mut self,
        address: impl Into<ServerAddress>,
        name: Name,
        mode: StartMode<'_>,
        code: &StartCode,
    ) -> Result<StartDraft, Error> {
        let address = address.into();
        address.require_keys()?;
        let prior = self.vault.review()?;
        self.vault.reload()?;
        if prior != self.vault.review()? {
            self.switch_to = None;
        }
        if self.switch_to.as_ref() != Some(&address) || !self.disposable_join() {
            self.check_no_pending()?;
        }
        self.check_address(&address)?;
        Self::check_start_profile(self.address(), &address, &mode)?;
        let active = self.vault.state.active.as_ref();
        let keys = DeviceKeys::random();
        let mut proposer = wire::connect(&address, &keys.signing).await?;
        wire::prove_start(&mut proposer, code, matches!(mode, StartMode::First)).await?;
        wire::begin(&mut proposer, matches!(mode, StartMode::First)).await?;
        let mut saved_keys_shared = true;
        let old = match mode {
            StartMode::First => None,
            StartMode::Again => {
                let profile = active.ok_or(Error::NotSetUp)?;
                Some(profile.list()?)
            }
            StartMode::WithWords(text) => {
                let words = RecoveryKey::from_words(text)?;
                let mut peer = wire::connect(&address, &words.signing()).await?;
                wire::prove_start(&mut peer, code, false).await?;
                let saved = wire::words_state(&mut peer).await.map_err(|error| {
                    // This new start is open and proven, so a refusal is about
                    // the key. A server closed for restore says so with Closed.
                    if !matches!(
                        error,
                        Error::Server(
                            essorun_connection::Problem::Forbidden
                                | essorun_connection::Problem::Closed
                        )
                    ) {
                        error
                    } else if active.is_some() {
                        Error::WrongSavedRecovery
                    } else {
                        Error::WrongRecovery
                    }
                })?;
                let local = active.map(Profile::list).transpose()?;
                if let Some(local) = &local {
                    let head = saved.head();
                    if head.number() < local.number()
                        && local.links(head.number() - 1).first() == Some(&head.to_bytes())
                    {
                        return Err(Error::OlderRecovery);
                    }
                }
                let mut recovered = saved.restore(&words)?;
                if let Some(local) = &local {
                    saved_keys_shared = recovered.keeps_start_history(local);
                    recovered.keep_local_history(local);
                }
                Some(recovered)
            }
        };
        let source_complete = saved_keys_shared && old.as_ref().is_none_or(DeviceList::is_complete);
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
            saved_history_preferred: !saved_keys_shared,
            review: self.vault.review()?,
            proposer,
            code: code.clone(),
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
            address: candidate.address.clone(),
            first: *first,
            approval_words: wire::approval_words(&decode_change(change)?),
        }))
    }

    /// Use a fresh line to check or resend the same signed proposal.
    pub fn use_start_address(&mut self, address: &ServerAddress) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        let mut next = self.vault.state.clone();
        let Some(Pending::Start { candidate, .. }) = &mut next.pending else {
            return Err(Error::NotSetUp);
        };
        if !candidate.address.same_server(address) {
            return Err(Error::PendingStart);
        }
        if candidate.address != *address {
            candidate.address = address.clone();
            candidate.door_revision = 0;
            self.vault.save(next)?;
        }
        Ok(())
    }

    pub async fn start(&mut self, start: CheckedStart) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        if self.vault.review()? != start.review {
            return Err(Error::StaleReview);
        }
        if self.switch_to.as_ref() != Some(&start.candidate.address) || !self.disposable_join() {
            self.check_no_pending()?;
        }
        self.check_address(&start.candidate.address)?;
        let mut peer = start.proposer;
        if let Err(error) = wire::begin(&mut peer, start.first).await {
            if !matches!(error, Error::NoAnswer(_)) {
                return Err(error);
            }
            // The approval socket may have idled out while the words were
            // being written down. No proposal has been sent yet.
            peer =
                wire::connect(&start.candidate.address, &start.candidate.keys()?.signing).await?;
            wire::prove_start(&mut peer, &start.code, start.first).await?;
            wire::begin(&mut peer, start.first).await?;
        }
        drop(start.code);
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
        let _mutation = self.vault.mutation()?;
        self.check_saved_start().await
    }

    async fn check_saved_start(&mut self) -> Result<bool, Error> {
        let Some(Pending::Start {
            candidate, change, ..
        }) = &self.vault.state.pending
        else {
            return Ok(false);
        };
        let (candidate, change) = (candidate.clone(), decode_change(change)?);
        let keys = candidate.keys()?;
        let mut peer = wire::connect(&candidate.address, &keys.signing).await?;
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
        if !removed {
            candidate.take_login_door(&peer)?;
        }
        self.activate(candidate)?;
        if removed {
            Err(Error::Removed)
        } else {
            Ok(true)
        }
    }

    /// Explicitly submit the saved, already checked proposal after a lost reply.
    /// The caller should show the same six words again before calling this.
    pub async fn resume_start(&mut self, code: &StartCode) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        if self.check_saved_start().await? {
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
        let mut peer = wire::connect(&candidate.address, &candidate.keys()?.signing).await?;
        wire::prove_start(&mut peer, code, *first).await?;
        wire::begin(&mut peer, *first).await?;
        self.send_start(peer, change).await
    }

    async fn send_start(
        &mut self,
        peer: essorun_connection::Client,
        change: Change,
    ) -> Result<(), Error> {
        let mut peer = peer;
        let sent = wire::write(&mut peer, Frame::new(Kind::Start, change.to_bytes())).await;
        drop(peer);
        self.vault
            .reload()
            .map_err(|error| Error::Uncertain(Box::new(error)))?;
        match self.check_saved_start().await {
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

/// The result of checking a proposed server address with this computer's keys.
pub struct AddressReview {
    address: ServerAddress,
    review: Review,
    same_list: bool,
    older: bool,
    verified: Option<DeviceList>,
}

impl AddressReview {
    pub fn same_list(&self) -> bool {
        self.same_list
    }

    pub fn older(&self) -> bool {
        self.older
    }
}

impl Computer {
    pub async fn review_address(
        &mut self,
        address: impl Into<ServerAddress>,
    ) -> Result<AddressReview, Error> {
        self.review_address_for_setup(address, None).await
    }

    pub async fn review_address_for_setup(
        &mut self,
        address: impl Into<ServerAddress>,
        code: Option<&StartCode>,
    ) -> Result<AddressReview, Error> {
        let address = address.into();
        address.require_keys()?;
        self.vault.reload()?;
        if !self.disposable_join() {
            self.check_no_pending()?;
        }
        let profile = self.vault.state.active.as_ref().ok_or(Error::NotSetUp)?;
        let keys = profile.keys()?;
        let list = profile.list()?;
        let mut peer = wire::connect(&address, &keys.signing).await?;
        let mut older = false;
        let mut verified = None;
        let same_list =
            if matches!(peer.role(), Role::Device | Role::Removed) {
                let from = list.number().saturating_sub(1);
                let links = match Links::read(&mut peer, from).await {
                    Err(Error::Server(essorun_connection::Problem::Closed))
                        if peer.role() == Role::Device && code.is_some() =>
                    {
                        wire::prove_start(&mut peer, code.unwrap(), false).await?;
                        wire::begin(&mut peer, false).await?;
                        Links::read(&mut peer, from).await?
                    }
                    result => result?,
                };
                let view = links.view();
                let present = list
                    .members()
                    .devices()
                    .iter()
                    .any(|entry| entry.device == keys.id());
                if !present {
                    // A removed computer's list stops at its removal link.
                    view.links.last() == Some(&list.members().to_bytes())
                } else {
                    match list.follow(&keys, &view, None) {
                        Ok(followed) if followed.removed_by.is_some() => true,
                        Ok(followed) if followed.parts == Parts::Good && view.letter.is_some() => {
                            if peer.role() == Role::Device
                                && followed.list.members().devices().iter().any(|entry| {
                                    entry.id == profile.id && entry.device == keys.id()
                                })
                            {
                                verified = Some(followed.list);
                            }
                            true
                        }
                        Ok(_) => return Err(essorun_core::Refused::PartMissing.into()),
                        Err(essorun_core::Refused::Older) => {
                            older = true;
                            true
                        }
                        Err(essorun_core::Refused::OtherMembers) => false,
                        Err(error) => return Err(error.into()),
                    }
                }
            } else {
                false
            };
        Ok(AddressReview {
            address,
            review: self.vault.review()?,
            same_list,
            older,
            verified,
        })
    }

    /// The caller has approved moving to this address. For another server,
    /// preserve the old profile on disk until setup or pairing is complete.
    pub fn accept_address(&mut self, review: AddressReview) -> Result<(), Error> {
        self.save_address(review, None)
    }

    /// Keep a pairing only after the new address showed a current signed list
    /// that still includes this computer. Setup also supports deliberate recovery.
    pub async fn move_to(
        &mut self,
        from: &ServerAddress,
        address: ServerAddress,
    ) -> Result<(), Error> {
        let mut review = self.review_address(address).await?;
        if self.address() != Some(from) {
            return Err(Error::StaleReview);
        }
        let list = review.verified.take().ok_or({
            if review.older {
                Error::Refused(essorun_core::Refused::Older)
            } else if review.same_list {
                Error::Removed
            } else {
                Error::DifferentList
            }
        })?;
        self.save_address(review, Some(list))
    }

    fn save_address(
        &mut self,
        review: AddressReview,
        list: Option<DeviceList>,
    ) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        if self.vault.review()? != review.review {
            return Err(Error::StaleReview);
        }
        if review.same_list {
            let mut next = self.vault.state.clone();
            let profile = next.active.as_mut().ok_or(Error::NotSetUp)?;
            profile.address = review.address;
            profile.door_revision = 0;
            // Connections opened before this save cannot update the new line,
            // even if the server still uses the same public key.
            profile.address_generation = profile.address_generation.wrapping_add(1);
            if let Some(list) = list {
                profile.set_list(&list);
                profile.blocked = false;
            }
            if self.disposable_join() {
                next.pending = None;
            }
            self.vault.save(next)?;
        } else {
            self.switch_to = Some(review.address);
        }
        Ok(())
    }
}
