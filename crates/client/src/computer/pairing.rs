use std::{net::SocketAddr, time::Duration};

use essorun_connection::{Frame, Kind, Problem, Role};
use essorun_core::{
    Refused,
    api::Moment,
    devices::{Edit, Kind as MemberKind, Known},
    id::Id,
    keys::DeviceKeys,
    members::{MembersName, ServerView},
    name::Name,
    pairing::{
        COUNTS_FOR, PairingCode, UnconfirmedOffer, UnconfirmedWelcome, Welcome, still_counts,
    },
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
}

pub struct ComputerOffer {
    pub code: Zeroizing<String>,
    pub words: String,
}

pub struct ComputerWelcome {
    welcome: UnconfirmedWelcome,
    id: Id,
}

impl ComputerWelcome {
    pub fn words(&self) -> &str {
        self.welcome.words()
    }
}

impl Computer {
    pub async fn read_offer(&mut self, text: &str, kind: MemberKind) -> Result<AddOffer, Error> {
        self.check_no_pending()?;
        let code = PairingCode::from_text(text)?;
        let mut current = self.current().await?;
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
        self.check_no_pending()?;
        let current = self.current().await?;
        if current.list.members().name() != offer.list {
            return Err(Error::StaleReview);
        }
        let new = offer.seen.user_agreed();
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
        let welcome = Welcome::lock(&planned.list, &offer.code, &new)?;
        let words = Welcome::words(&new, &welcome);
        let purpose = Purpose::Add {
            name: new.name,
            slot: offer.code.slot(),
            welcome,
            words,
        };
        self.submit(current, change, purpose).await
    }

    pub fn joining(&self) -> Option<(SocketAddr, &Name)> {
        match &self.vault.state.pending {
            Some(Pending::Join(join)) => Some((join.candidate.address, &join.name)),
            _ => None,
        }
    }

    /// Start or reopen the offer from this computer. An explicit call can
    /// publish the same offer if the prior call lost its answer.
    pub async fn offer_computer(
        &mut self,
        address: SocketAddr,
        name: Name,
    ) -> Result<ComputerOffer, Error> {
        if let Some(active) = &self.vault.state.active
            && active.address != address
        {
            return Err(Error::OtherServer);
        }
        let mut join = match &self.vault.state.pending {
            Some(Pending::Join(join)) => {
                if address != join.candidate.address || name != join.name {
                    return Err(Error::OtherPairing);
                }
                join.clone()
            }
            _ => {
                self.check_no_pending()?;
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
                        id,
                        address,
                        keys: keys.to_secret_bytes().to_vec(),
                        list: Vec::new(),
                        shown: [0; 2],
                        blocked: false,
                    },
                    name,
                    code: code.to_secret_text().to_string(),
                    offer: known.offer(&code)?,
                    sent: false,
                    made: Moment::now().0,
                    welcome: None,
                };
                self.save_join(draft.clone())?;
                draft
            }
        };
        let code = PairingCode::from_text(&join.code)?;
        let known = join.known()?;
        if join.welcome.is_none() && !still_counts(Moment(join.made), Moment::now()) {
            self.clear_join()?;
            return Err(Error::JoinExpired);
        }
        if !join.sent {
            let keys = join.candidate.keys()?;
            let mut peer = wire::connect(address, &keys.signing).await?;
            match peer.role() {
                Role::Unknown => {
                    let mut body = slot(&code);
                    body.extend_from_slice(&join.offer);
                    wire::write(&mut peer, Frame::new(Kind::Offer, body)).await?;
                }
                Role::Device => {}
                _ => return Err(Error::OtherPairing),
            }
            join.sent = true;
            self.save_join(join)?;
        }
        Ok(ComputerOffer {
            code: code.to_secret_text(),
            words: known.offer_words(),
        })
    }

    /// Wait for a welcome to the saved offer. Reads can poll a slot, but no
    /// membership change, offer or welcome is ever sent again by this wait.
    pub async fn wait_for_computer(&mut self) -> Result<ComputerWelcome, Error> {
        let Some(Pending::Join(join)) = &self.vault.state.pending else {
            return Err(Error::OtherPairing);
        };
        let mut join = join.clone();
        let code = PairingCode::from_text(&join.code)?;
        let known = join.known()?;
        if let Some(bytes) = &join.welcome {
            return Ok(ComputerWelcome {
                welcome: Welcome::open(&code, &known, bytes)?,
                id: known.id,
            });
        }
        let left = COUNTS_FOR.saturating_sub(Moment::now().0.saturating_sub(join.made).max(0));
        let by = Instant::now() + Duration::from_millis(left.max(0) as u64);
        let bytes = timeout_at(by, read_welcome(&join, &code)).await;
        let bytes = match bytes {
            Ok(result) => result?,
            Err(_) => {
                self.clear_join()?;
                return Err(Error::JoinExpired);
            }
        };
        let welcome = Welcome::open(&code, &known, &bytes)?;
        join.welcome = Some(bytes);
        self.save_join(join)?;
        Ok(ComputerWelcome {
            welcome,
            id: known.id,
        })
    }

    /// Keep the signed list only after the caller confirmed the final six words.
    pub async fn join_computer(&mut self, welcome: ComputerWelcome) -> Result<(), Error> {
        let Some(Pending::Join(join)) = &self.vault.state.pending else {
            return Err(Error::OtherPairing);
        };
        if welcome.id != join.candidate.id || join.welcome.is_none() {
            return Err(Error::OtherPairing);
        }
        let (candidate, keys) = (&join.candidate, join.candidate.keys()?);
        let mut peer = wire::connect(candidate.address, &keys.signing).await?;
        let links = Links::read(&mut peer, 0).await?;
        let old = self
            .vault
            .state
            .active
            .as_ref()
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
        let mut next = self.vault.state.clone();
        next.active = Some(new);
        next.pending = None;
        self.vault
            .save(next)
            .map_err(|error| Error::SavedRemotely(Box::new(error)))
    }

    /// The user declined the comparison. The adding computer may already have
    /// put this identity in the signed list.
    pub fn decline_join(&mut self) -> Result<(), Error> {
        if matches!(&self.vault.state.pending, Some(Pending::Join(_))) {
            self.clear_join()?;
        }
        Ok(())
    }

    fn clear_join(&mut self) -> Result<(), Error> {
        let mut next = self.vault.state.clone();
        next.pending = None;
        self.vault.save(next)
    }

    fn save_join(&mut self, join: Join) -> Result<(), Error> {
        let mut next = self.vault.state.clone();
        next.pending = Some(Pending::Join(join));
        self.vault.save(next)
    }
}

impl Join {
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
    let mut peer = wire::connect(join.candidate.address, &keys.signing).await?;
    loop {
        match wire::ask(
            &mut peer,
            Frame::new(Kind::TakeWelcome, slot(code)),
            Kind::Data,
        )
        .await
        {
            Err(Error::Server(Problem::Missing)) => {}
            Err(Error::NoAnswer(_)) => {
                // A role change fences an unknown login. Reconnect for reads only.
                peer = wire::connect(join.candidate.address, &keys.signing).await?;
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
