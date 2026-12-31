use std::{sync::Arc, time::Duration};

use essorun_connection::{Backoff, Frame, Kind, Problem, Role, limits};
use essorun_core::{
    Refused,
    address::ServerAddress,
    api::{LocalRequest, Reply},
    devices::{Kind as MemberKind, Known},
    id::Id,
    keys::DeviceKeys,
    name::Name,
    pairing::{COUNTS_FOR, PairingCode, UnconfirmedWelcome, Welcome},
};
use essorun_store::daemon::Pairing;
use tokio::{
    sync::Mutex,
    time::{Instant, sleep, timeout_at},
};

use super::{
    Remote,
    wire::{Error, Links, Peer, ask},
};
use crate::{daemon::other, database::Database};

const EXPIRED: &str = "the pairing ended. Start pairing again";
const NOT_AGREED: &str = "compare the words before agreeing to pair the machine";
const DELETIONS_CHANGED: &str =
    "more session copy deletions are waiting. Review them before changing the pairing";

pub(super) struct Attempt {
    ticket: Id,
    server: ServerAddress,
    keys: DeviceKeys,
    known: Known,
    code: PairingCode,
    offer: Vec<u8>,
    until: Instant,
    /// The locked welcome, once it is here. It stays until the pairing is saved.
    welcome: Mutex<Option<Vec<u8>>>,
}

/// The first part of a name such as `studio.local`.
fn name_of_machine() -> Name {
    let host = nix::unistd::gethostname().unwrap_or_default();
    let host = host.to_string_lossy();
    let first = host.split('.').next().unwrap_or_default();
    Name::new(first).unwrap_or_else(|_| Name::new("Machine").expect("a short name"))
}

impl Remote {
    pub async fn local(&self, db: &Database, request: LocalRequest) -> Reply {
        self.pair(db, request).await.unwrap_or_else(other)
    }

    async fn pair(&self, db: &Database, request: LocalRequest) -> Result<Reply, Error> {
        match request {
            LocalRequest::PairStart { server, name } => {
                self.offer(db, server, name.unwrap_or_else(name_of_machine))
                    .await
            }
            LocalRequest::PairWait { ticket } => self.wait_for_welcome(&ticket).await,
            LocalRequest::PairAgree { ticket } => self.agree(db, &ticket, 0).await,
            LocalRequest::PairAgreeReviewed { ticket, deletions } => {
                self.agree(db, &ticket, deletions).await
            }
            LocalRequest::PairingReview => Ok(Reply::PairingReview {
                deletions: db.read(|store| store.pending_copy_deletions()).await?,
            }),
            LocalRequest::Unpair => self.unpair(db, 0).await,
            LocalRequest::UnpairReviewed { deletions } => self.unpair(db, deletions).await,
            LocalRequest::MoveSource => self.move_source(db).await,
            LocalRequest::Move { source, server } => self.move_to(db, source, server).await,
        }
    }

    async fn unpair(&self, db: &Database, deletions: u64) -> Result<Reply, Error> {
        let mut pending = self.pending.lock().await;
        if !db
            .change(move |store| store.set_pairing_reviewed(None, deletions))
            .await?
        {
            return Err(Error::Text(DELETIONS_CHANGED));
        }
        *pending = None;
        self.set_status(db, None, None);
        self.changed.send_modify(|_| {});
        Ok(Reply::Done)
    }

    async fn offer(
        &self,
        db: &Database,
        server: ServerAddress,
        name: Name,
    ) -> Result<Reply, Error> {
        server
            .require_keys()
            .map_err(essorun_connection::Error::from)?;
        let mut pending = self.pending.lock().await;
        let replacing = db.read(|store| store.paired_server()).await?;
        let keys = DeviceKeys::random();
        let known = Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Machine,
            name,
        };
        let code = PairingCode::random();
        let offer = known.offer(&code)?;
        let client = super::connect(&server, &keys.signing).await?;
        if client.role() != Role::Unknown {
            return Err(Error::Text("the server already knows the new pairing keys"));
        }
        let ticket = Id::random();
        let reply = Reply::PairOffer {
            ticket: ticket.clone(),
            code: code.to_secret_text().to_string(),
            words: known.offer_words(),
            replacing: replacing.map(|address| address.without_keys()),
        };
        *pending = Some(Arc::new(Attempt {
            ticket,
            server,
            keys,
            known,
            code,
            offer,
            until: Instant::now() + Duration::from_millis(COUNTS_FOR as u64),
            welcome: Mutex::default(),
        }));
        Ok(reply)
    }

    async fn attempt(&self, ticket: &Id) -> Result<Arc<Attempt>, Error> {
        self.pending
            .lock()
            .await
            .as_ref()
            .filter(|attempt| attempt.ticket == *ticket && Instant::now() < attempt.until)
            .cloned()
            .ok_or(Error::Text(EXPIRED))
    }

    async fn wait_for_welcome(&self, ticket: &Id) -> Result<Reply, Error> {
        let attempt = self.attempt(ticket).await?;
        let mut saved = attempt.welcome.lock().await;
        let welcome = match saved.as_ref() {
            Some(bytes) => attempt.open(bytes)?,
            None => {
                let (bytes, welcome) = timeout_at(attempt.until, attempt.welcome())
                    .await
                    .map_err(|_| Error::Text(EXPIRED))??;
                *saved = Some(bytes);
                welcome
            }
        };
        Ok(Reply::PairWords {
            words: welcome.words().to_owned(),
        })
    }

    async fn agree(&self, db: &Database, ticket: &Id, deletions: u64) -> Result<Reply, Error> {
        let attempt = self.attempt(ticket).await?;
        // The other device has added this machine already. So when something goes
        // wrong here, the user can say yes again.
        let welcome = {
            let saved = attempt.welcome.try_lock();
            let saved = saved.map_err(|_| Error::Text(NOT_AGREED))?;
            let bytes = saved.as_ref().ok_or(Error::Text(NOT_AGREED))?;
            attempt.open(bytes)?.user_agreed()
        };
        let mut client = super::connect(&attempt.server, &attempt.keys.signing).await?;
        let links = Links::read(&mut Peer::new(&mut client, None), 0).await?;
        let list = welcome.join(&attempt.keys, &links.view(), None)?.list;
        let mut pending = self.pending.lock().await;
        if !pending
            .as_ref()
            .is_some_and(|one| Arc::ptr_eq(one, &attempt))
            || Instant::now() >= attempt.until
        {
            return Err(Error::Text(EXPIRED));
        }
        let server = if let Some(door) = client.door_update() {
            door.apply(&attempt.server)?
        } else {
            attempt.server.clone()
        };
        let pairing = Pairing {
            server,
            door_revision: client.door_update().map_or(0, |door| door.revision),
            machine: attempt.known.id.clone(),
            keys: DeviceKeys::from_secret_bytes(&attempt.keys.to_secret_bytes())?,
            list,
            blocked: None,
        };
        if pairing.list.present_signer(&pairing.machine) != Some(pairing.keys.id().signer) {
            return Err(Refused::Removed.into());
        }
        let status = super::offline(&pairing.server);
        if !db
            .change(move |store| store.set_pairing_reviewed(Some(&pairing), deletions))
            .await?
        {
            return Err(Error::Text(DELETIONS_CHANGED));
        }
        *pending = None;
        self.set_status(db, Some(status), None);
        self.changed.send_modify(|_| {});
        Ok(Reply::Done)
    }
}

impl Attempt {
    fn open(&self, bytes: &[u8]) -> Result<UnconfirmedWelcome, Error> {
        Ok(Welcome::open(&self.code, &self.known, bytes)?)
    }

    async fn welcome(&self) -> Result<(Vec<u8>, UnconfirmedWelcome), Error> {
        let slot = self.code.slot();
        let mut client = None;
        let mut backoff = Backoff::for_pairing();
        loop {
            let (peer, since) = match client.as_mut() {
                Some(connection) => connection,
                None => match super::connect(&self.server, &self.keys.signing).await {
                    Ok(peer) if peer.role() == Role::Removed => return Err(Refused::Removed.into()),
                    Ok(mut peer) => {
                        let since = Instant::now();
                        if peer.role() == Role::Unknown
                            && let Err(error) = peer
                                .offer_when_open(slot.as_str().as_bytes(), &self.offer)
                                .await
                        {
                            // Quick cuts keep the longer pause. One address has
                            // only a few logins a minute.
                            if since.elapsed() >= limits::PAIR_RETRY {
                                backoff = Backoff::for_pairing();
                            }
                            if matches!(
                                error,
                                essorun_connection::Error::Io(_)
                                    | essorun_connection::Error::Timeout
                                    | essorun_connection::Error::OutcomeUnknown
                            ) {
                                sleep(backoff.next_delay()).await;
                                continue;
                            }
                            return Err(error.into());
                        }
                        client.insert((peer, since))
                    }
                    Err(error) if error.retryable_login() => {
                        sleep(backoff.next_delay()).await;
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                },
            };
            let frame = Frame::new(Kind::TakeWelcome, slot.as_str().as_bytes().to_vec());
            // The server keeps this reply until the code expires. If the local
            // tool hangs up during this request, the next waiter can ask again.
            match ask(peer, frame, Kind::Data).await {
                Ok(bytes) => {
                    let welcome = self.open(&bytes)?;
                    return Ok((bytes, welcome));
                }
                Err(Error::Server(Problem::Missing)) => {
                    if since.elapsed() >= limits::PAIR_RETRY {
                        backoff = Backoff::for_pairing();
                    }
                }
                // The server cuts the offer connection when its role changes.
                Err(Error::Wire(
                    essorun_connection::Error::Io(_) | essorun_connection::Error::Timeout,
                )) => {
                    client = None;
                    sleep(backoff.next_delay()).await;
                    continue;
                }
                Err(error) => return Err(error),
            }
            sleep(Duration::from_millis(300)).await;
        }
    }
}
