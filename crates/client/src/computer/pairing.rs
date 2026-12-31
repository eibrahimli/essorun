use std::time::Duration;

use essorun_connection::{Backoff, Client, Frame, Kind, Problem, Role, limits};
use essorun_core::{
    Refused,
    address::ServerAddress,
    api::Moment,
    devices::{Edit, Kind as MemberKind, Known},
    id::Id,
    keys::DeviceKeys,
    members::{MembersName, ServerView},
    name::Name,
    pairing::{COUNTS_FOR, PairingCode, UnconfirmedOffer, UnconfirmedWelcome, Welcome},
};
use tokio::time::{Instant, sleep, timeout_at};
use zeroize::Zeroizing;

use super::{
    Computer, EditOutcome, Error,
    vault::{Join, Pending, Profile, Purpose},
    wire::{self, Links},
};

/// The proposed member and the first six words, before the user approves it.
pub struct AddOffer {
    code: PairingCode,
    seen: UnconfirmedOffer,
    list: MembersName,
}

impl AddOffer {
    pub fn name(&self) -> &Name {
        self.seen.name()
    }

    pub fn words(&self) -> String {
        self.seen.words()
    }

    pub(super) fn plan(
        self,
        current: &super::membership::Current,
    ) -> Result<(essorun_core::members::Change, Purpose), Error> {
        let new = self.seen.user_agreed();
        let change = current
            .list
            .change(&current.keys.signing, Edit::Add(&new))?;
        let view = ServerView {
            links: vec![change.link().to_bytes()],
            letter: change.letter_for(current.keys.id().signer),
            copy: Some(change.copy()),
            ..Default::default()
        };
        // Plan the exact welcome now, but give it to the server only after the
        // new link is verified. That lets us finish the same pairing after a crash.
        let planned = current.list.follow(&current.keys, &view, Some(&change))?;
        let welcome = Welcome::lock(&planned.list, &self.code, &new)?;
        let words = Welcome::words(&new, &welcome);
        let purpose = Purpose::Add {
            name: new.name,
            slot: self.code.slot(),
            welcome,
            words,
            member: Some(new.id),
            delivered: false,
        };
        Ok((change, purpose))
    }
}

pub struct ComputerOffer {
    pub code: Zeroizing<String>,
    pub words: String,
}

pub struct ComputerWelcome {
    name: Name,
    welcome: UnconfirmedWelcome,
    id: Id,
}

impl ComputerWelcome {
    pub fn name(&self) -> &Name {
        &self.name
    }

    pub fn words(&self) -> &str {
        self.welcome.words()
    }
}

impl Computer {
    pub async fn read_offer(&mut self, text: &str, kind: MemberKind) -> Result<AddOffer, Error> {
        self.vault.reload()?;
        self.check_no_pending()?;
        let code = PairingCode::from_text(text)?;
        let mut current = self.read_current().await?;
        let bytes = wire::ask(
            &mut current.peer,
            Frame::new(Kind::TakeOffer, slot(&code)),
            Kind::Data,
        )
        .await
        .map_err(pair_error)?;
        let seen = UnconfirmedOffer::open(&code, kind, &bytes)?;
        Ok(AddOffer {
            code,
            seen,
            list: current.list.members().name(),
        })
    }

    /// The caller has shown the name and the first six words and received consent.
    pub async fn add(&mut self, offer: AddOffer) -> Result<EditOutcome, Error> {
        let _mutation = self.vault.mutation()?;
        self.check_no_pending()?;
        let current = self.current().await?;
        if current.list.members().name() != offer.list {
            return Err(Error::StaleReview);
        }
        let (change, purpose) = offer.plan(&current)?;
        self.submit(current, change, purpose).await
    }

    pub(super) fn disposable_join(&self) -> bool {
        matches!(&self.vault.state.pending, Some(Pending::Join(join)) if
            !join.attempted || join.expired())
    }

    pub fn joining(&self) -> Option<(&ServerAddress, &Name)> {
        match &self.vault.state.pending {
            Some(Pending::Join(join)) => Some((&join.candidate.address, &join.name)),
            _ => None,
        }
    }

    /// Make or reopen the code. The offer waits for the connected device.
    pub async fn offer_computer(
        &mut self,
        address: impl Into<ServerAddress>,
        name: Name,
    ) -> Result<ComputerOffer, Error> {
        let address = address.into();
        address.require_keys()?;
        let _mutation = self.vault.mutation()?;
        if !self
            .joining()
            .is_some_and(|(saved, _)| saved.same_server(&address))
        {
            self.check_address(&address)?;
        }
        let saved = match &self.vault.state.pending {
            Some(Pending::Join(join)) => {
                let matches = address.same_server(&join.candidate.address) && name == join.name;
                let expired = join.expired();
                if matches && (!expired || join.welcome.is_some()) {
                    Some(join.clone())
                } else if expired || !join.attempted {
                    None
                } else {
                    return Err(Error::OtherPairing);
                }
            }
            _ => {
                self.check_no_pending()?;
                None
            }
        };
        let join = match saved {
            Some(mut join) => {
                if join.candidate.address != address {
                    join.candidate.address = address;
                    join.candidate.door_revision = 0;
                    self.save_join(join.clone())?;
                }
                join
            }
            None => {
                let keys = DeviceKeys::random();
                let id = Id::random();
                let code = PairingCode::random();
                let known = Known {
                    id: id.clone(),
                    device: keys.id(),
                    kind: MemberKind::Computer,
                    name: name.clone(),
                };
                let draft = Join {
                    candidate: Profile {
                        door_revision: 0,
                        address_generation: 0,
                        id,
                        address,
                        keys: keys.to_secret_bytes().to_vec(),
                        list: Vec::new(),
                        shown: [0; 2],
                        blocked: false,
                        confirming_join: false,
                        recovery_notices: Vec::new(),
                    },
                    name,
                    code: code.to_secret_text().to_string(),
                    offer: known.offer(&code)?,
                    attempted: false,
                    made: Moment::now().0,
                    welcome: None,
                };
                self.save_join(draft.clone())?;
                draft
            }
        };
        let code = PairingCode::from_text(&join.code)?;
        let known = join.known()?;
        if !join.attempted {
            let keys = join.candidate.keys()?;
            let peer = wire::connect(&join.candidate.address, &keys.signing).await?;
            if !matches!(peer.role(), Role::Unknown | Role::Device) {
                return Err(Error::OtherPairing);
            }
        }
        Ok(ComputerOffer {
            code: code.to_secret_text(),
            words: known.offer_words(),
        })
    }

    /// Wait for an open slot, send the saved offer, and read the welcome.
    pub async fn wait_for_computer(&mut self) -> Result<ComputerWelcome, Error> {
        let _mutation = self.vault.mutation()?;
        let Some(Pending::Join(join)) = &self.vault.state.pending else {
            return Err(Error::OtherPairing);
        };
        let mut join = join.clone();
        let code = PairingCode::from_text(&join.code)?;
        let known = join.known()?;
        if let Some(bytes) = &join.welcome {
            return Ok(ComputerWelcome {
                name: join.name.clone(),
                welcome: Welcome::open(&code, &known, bytes)?,
                id: known.id,
            });
        }
        if !join.attempted {
            join.attempted = true;
            self.save_join(join.clone())?;
        }
        let left = COUNTS_FOR.saturating_sub(Moment::now().0.saturating_sub(join.made).max(0));
        let by = Instant::now() + Duration::from_millis(left.max(0) as u64);
        let bytes = timeout_at(by, read_welcome(&join, &code)).await;
        let bytes = match bytes {
            Ok(result) => result?,
            Err(_) => return Err(Error::JoinExpired),
        };
        let welcome = Welcome::open(&code, &known, &bytes)?;
        join.welcome = Some(bytes);
        let name = join.name.clone();
        self.save_join(join)?;
        Ok(ComputerWelcome {
            name,
            welcome,
            id: known.id,
        })
    }

    /// Keep the signed list only after the caller confirmed the final six words.
    pub async fn join_computer(&mut self, welcome: ComputerWelcome) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        let Some(Pending::Join(join)) = &self.vault.state.pending else {
            return Err(Error::OtherPairing);
        };
        if welcome.id != join.candidate.id || join.welcome.is_none() {
            return Err(Error::OtherPairing);
        }
        let (candidate, keys) = (&join.candidate, join.candidate.keys()?);
        let mut peer = wire::connect(&candidate.address, &keys.signing).await?;
        let links = Links::read(&mut peer, 0).await?;
        let old = self
            .vault
            .state
            .active
            .as_ref()
            .filter(|profile| profile.address.same_server(&candidate.address))
            .map(Profile::list)
            .transpose()?;
        let followed = welcome
            .welcome
            .user_agreed()
            .join(&keys, &links.view(), old.as_ref())?;
        if peer.role() != Role::Device || followed.removed_by.is_some() {
            return Err(Refused::Removed.into());
        }
        let mut new = candidate.clone();
        new.set_list(&followed.list);
        new.take_login_door(&peer)?;
        new.confirming_join = true;
        let confirmation = followed.list.confirm(&new.id, &keys.signing);
        self.activate(new)?;
        self.finish_join_confirmation(&mut peer, confirmation).await
    }

    /// The user compared the words and this computer saved the pairing.
    /// Only the confirmation of that pairing may still be outstanding.
    pub fn confirming_join(&self, address: &ServerAddress) -> bool {
        self.vault
            .state
            .active
            .as_ref()
            .is_some_and(|profile| profile.address.same_server(address) && profile.confirming_join)
    }

    pub async fn resume_join_confirmation(&mut self, address: &ServerAddress) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        if !self.confirming_join(address) {
            return Err(Error::StaleReview);
        }
        let mut current = self.current_at(address).await?;
        let confirmation = current.list.confirm(&current.id, &current.keys.signing);
        self.finish_join_confirmation(&mut current.peer, confirmation)
            .await?;
        let mut next = self.vault.state.clone();
        let profile = next.active.as_mut().ok_or(Error::NotSetUp)?;
        let old = profile.address.clone();
        profile.address = address.clone();
        profile.take_login_door(&current.peer)?;
        if profile.address != old {
            self.vault.save(next)?;
        }
        Ok(())
    }

    /// The caller agreed to drop the saved confirmation. The pairing stays.
    pub fn forget_join_confirmation(&mut self, address: &ServerAddress) -> Result<(), Error> {
        let _mutation = self.vault.mutation()?;
        if !self.confirming_join(address) {
            return Err(Error::StaleReview);
        }
        self.clear_join_confirmation()
    }

    async fn finish_join_confirmation(
        &mut self,
        peer: &mut Client,
        confirmation: Vec<u8>,
    ) -> Result<(), Error> {
        wire::ask(peer, Frame::new(Kind::Confirm, confirmation), Kind::Ok)
            .await
            .and_then(|body| {
                if body.is_empty() {
                    Ok(())
                } else {
                    Err(Error::Protocol)
                }
            })
            .map_err(|error| Error::PairedUnconfirmed(Box::new(error)))?;
        self.clear_join_confirmation()
    }

    fn clear_join_confirmation(&mut self) -> Result<(), Error> {
        let mut next = self.vault.state.clone();
        next.active.as_mut().ok_or(Error::NotSetUp)?.confirming_join = false;
        self.vault.save(next)
    }

    /// The caller declined the comparison and agreed to discard this offer.
    pub fn decline_join(&mut self) -> Result<(), Error> {
        if matches!(&self.vault.state.pending, Some(Pending::Join(_))) {
            self.forget_pending()?;
        }
        Ok(())
    }

    /// Words from the exact welcome planned for an interrupted add.
    pub fn pending_welcome_words(&self) -> Option<&str> {
        match self.vault.state.pending.as_ref()? {
            Pending::Edit {
                purpose: Purpose::Add { words, .. },
                ..
            } => Some(words),
            _ => None,
        }
    }

    fn save_join(&mut self, join: Join) -> Result<(), Error> {
        let mut next = self.vault.state.clone();
        next.pending = Some(Pending::Join(join));
        self.vault.save(next)
    }
}

impl Join {
    fn expired(&self) -> bool {
        Moment::now().0.saturating_sub(self.made) >= COUNTS_FOR
    }

    fn known(&self) -> Result<Known, Error> {
        Ok(Known {
            id: self.candidate.id.clone(),
            device: self.candidate.keys()?.id(),
            kind: MemberKind::Computer,
            name: self.name.clone(),
        })
    }
}

async fn read_welcome(join: &Join, code: &PairingCode) -> Result<Vec<u8>, Error> {
    let keys: DeviceKeys = join.candidate.keys()?;
    let slot = slot(code);
    let mut client = None;
    let mut backoff = Backoff::for_pairing();
    loop {
        let (peer, since) = match client.as_mut() {
            Some(connection) => connection,
            None => match wire::connect(&join.candidate.address, &keys.signing).await {
                Ok(peer) if peer.role() == Role::Removed => return Err(Error::Removed),
                Ok(mut peer) => {
                    let since = Instant::now();
                    if peer.role() == Role::Unknown
                        && let Err(error) = peer.offer_when_open(&slot, &join.offer).await
                    {
                        // Quick cuts keep the longer pause. One address has only
                        // a few logins a minute.
                        if since.elapsed() >= limits::PAIR_RETRY {
                            backoff = Backoff::for_pairing();
                        }
                        let error = Error::from(error);
                        if matches!(error, Error::NoAnswer(_)) {
                            sleep(backoff.next_delay()).await;
                            continue;
                        }
                        return Err(error);
                    }
                    client.insert((peer, since))
                }
                Err(
                    Error::Offline(error)
                    | Error::Lookup(error)
                    | Error::LoginRefused(error)
                    | Error::LoginProblem(error),
                ) if error.retryable_login() => {
                    sleep(backoff.next_delay()).await;
                    continue;
                }
                Err(error) => return Err(error),
            },
        };
        match wire::ask(
            peer,
            Frame::new(Kind::TakeWelcome, slot.clone()),
            Kind::Data,
        )
        .await
        {
            Err(Error::Server(Problem::Missing)) => {
                if since.elapsed() >= limits::PAIR_RETRY {
                    backoff = Backoff::for_pairing();
                }
            }
            Err(Error::NoAnswer(_)) => {
                // A role change fences an unknown login. Reconnect for reads only.
                client = None;
                sleep(backoff.next_delay()).await;
                continue;
            }
            result => return result,
        }
        sleep(Duration::from_millis(300)).await;
    }
}

fn slot(code: &PairingCode) -> Vec<u8> {
    code.slot().as_str().as_bytes().to_vec()
}

fn pair_error(error: Error) -> Error {
    match error {
        Error::Server(Problem::Missing) => Error::PairingEnded,
        error => error,
    }
}
