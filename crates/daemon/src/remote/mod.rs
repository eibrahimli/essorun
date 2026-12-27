//! An optional connection. Losing it never cancels a request that was accepted.

mod copies;
mod pair;
mod wire;

use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use essorun_connection::{Backoff, Client, Fields, Frame, Kind, Problem, Role, limits};
use essorun_core::{
    Refused,
    api::{Moment, Request, ServerStatus},
    command::{Answer, LockedCommand},
    id::Id,
    keys::{DeviceKeys, Signer},
};
use essorun_store::daemon::{Blocked, Pairing};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::{Instant, sleep, sleep_until},
};

use crate::{
    daemon::{Daemon, other},
    point,
};

use copies::Copies;
use wire::{Error, Links, ask};

const COPY_INTERVAL: Duration = Duration::from_millis(300);
const MOST_WORKING: usize = 32;

#[derive(Default)]
pub(crate) struct Remote {
    status: Mutex<(Option<ServerStatus>, Option<String>)>,
    changed: watch::Sender<()>,
    pending: tokio::sync::Mutex<Option<Arc<pair::Attempt>>>,
}

impl Remote {
    pub fn status(&self) -> (Option<ServerStatus>, Option<String>) {
        self.status.lock().unwrap().clone()
    }

    fn set_status(&self, status: Option<ServerStatus>, warning: Option<String>) {
        *self.status.lock().unwrap() = (status, warning);
    }
}

fn offline(address: SocketAddr) -> ServerStatus {
    ServerStatus {
        address,
        connected: false,
        pending: None,
    }
}

async fn connect(
    address: SocketAddr,
    key: &essorun_core::keys::SigningKey,
) -> Result<Client, essorun_connection::Error> {
    #[cfg(debug_assertions)]
    if let Some(proxy) = crate::testing::settings().and_then(|settings| settings.remote_proxy) {
        let stream = tokio::time::timeout(limits::LOGIN, tokio::net::TcpStream::connect(proxy))
            .await
            .map_err(|_| essorun_connection::Error::Timeout)??;
        return Client::authenticate(stream, address, key).await;
    }
    Client::connect(address, key).await
}

pub(crate) async fn run(daemon: Arc<Daemon>) {
    let remote = &daemon.remote;
    let mut changed = remote.changed.subscribe();
    let mut stopping = daemon.hub.stopping.clone();
    let mut work = Work::new();
    let mut backoff = Backoff::default();
    loop {
        if *stopping.borrow() {
            return;
        }
        let pairing = daemon.hub.database.read(|store| store.pairing()).await;
        let mut pairing = match pairing {
            Ok(Some(pairing)) => pairing,
            result => {
                let warning = result
                    .is_err()
                    .then(|| "The server pairing could not be read.".into());
                remote.set_status(None, warning);
                tokio::select! {
                    _ = changed.changed() => {},
                    _ = stopping.changed() => return,
                    _ = sleep(backoff.next_delay()), if result.is_err() => {},
                }
                continue;
            }
        };
        let address = pairing.server;
        if let Some(blocked) = pairing.blocked {
            remote.set_status(Some(offline(address)), Some(blocked.reason().to_string()));
            tokio::select! {
                _ = changed.changed() => {},
                _ = stopping.changed() => return,
            }
            continue;
        }
        let connection = tokio::select! {
            result = connect(address, &pairing.keys.signing) => result,
            _ = changed.changed() => continue,
            _ = stopping.changed() => return,
        };
        let result = match connection {
            Ok(mut client) => {
                connected(
                    &daemon,
                    &mut client,
                    &mut pairing,
                    &mut work,
                    &mut changed,
                    &mut stopping,
                    &mut backoff,
                )
                .await
            }
            Err(error) => Err(error.into()),
        };
        if let Err(error) = result {
            remote.set_status(Some(offline(address)), Some(error.to_string()));
        } else {
            // A local pairing change already published its own status.
            backoff = Backoff::default();
            continue;
        }
        tokio::select! {
            _ = sleep(backoff.next_delay()) => {},
            _ = changed.changed() => backoff = Backoff::default(),
            _ = stopping.changed() => return,
        }
    }
}

async fn connected(
    daemon: &Arc<Daemon>,
    client: &mut Client,
    pairing: &mut Pairing,
    work: &mut Work,
    changed: &mut watch::Receiver<()>,
    stopping: &mut watch::Receiver<bool>,
    backoff: &mut Backoff,
) -> Result<(), Error> {
    if !matches!(client.role(), Role::Machine | Role::Removed) {
        return Err(Refused::Older.into());
    }
    follow(daemon, client, pairing, true).await?;
    let mut copies = Copies::new(daemon, client, &pairing.machine).await?;
    *backoff = Backoff::default();
    let mut next_copy = Instant::now();
    loop {
        work.ready
            .retain(|ready| ready.machine == pairing.machine && ready.until > Instant::now());
        tokio::select! {
            biased;
            _ = stopping.changed() => return Ok(()),
            _ = changed.changed() => return Ok(()),
            event = client.receive(), if work.ready.len() < MOST_WORKING => {
                let event = event?;
                match event.kind {
                    Kind::MembersChanged => follow(daemon, client, pairing, true).await?,
                    Kind::ForwardCommand => {
                        follow(daemon, client, pairing, false).await?;
                        work.accept(daemon, pairing, event.body).await?;
                    }
                    Kind::InventoryPage => {},
                    _ => return Err(essorun_connection::Error::Invalid.into()),
                }
            },
            result = work.results.recv() => {
                if let Some(result) = result {
                    work.ready.push_back(result);
                }
            }
            _ = std::future::ready(()), if !work.ready.is_empty() => {
                follow(daemon, client, pairing, false).await?;
                if let Some(answer) = work.ready.front() {
                    answer.send(client, pairing).await?;
                    work.ready.pop_front();
                }
            }
            _ = async { if next_copy > Instant::now() { sleep_until(next_copy).await } } => {
                let pending = copies.step(daemon, client, pairing).await?;
                // Give foreground work time between copy batches during a catch-up.
                let working = daemon.hub.places.count().0 != 0;
                next_copy = Instant::now() + if pending && !working { Duration::ZERO } else { COPY_INTERVAL };
                daemon.remote.set_status(Some(ServerStatus {
                    address: pairing.server,
                    connected: true,
                    pending: Some(copies.pending()),
                }), copies.warning());
            }
        }
    }
}

async fn follow(
    daemon: &Daemon,
    client: &mut Client,
    pairing: &mut Pairing,
    confirm: bool,
) -> Result<(), Error> {
    let links = Links::read(client, pairing.list.number()).await?;
    let followed = pairing.list.follow(&pairing.keys, &links.view(), None);
    let list = match followed {
        Ok(followed) if followed.removed_by.is_none() => followed.list,
        Ok(followed) => {
            save_list(
                daemon,
                &pairing.machine,
                followed.list,
                Some(Blocked::Removed),
            )
            .await?;
            return Err(Refused::Removed.into());
        }
        Err(Refused::Older) => return Err(Refused::Older.into()),
        Err(_) => {
            save_list(
                daemon,
                &pairing.machine,
                pairing.list.clone(),
                Some(Blocked::Different),
            )
            .await?;
            return Err(Refused::OtherMembers.into());
        }
    };
    let moved = list != pairing.list;
    if moved {
        save_list(daemon, &pairing.machine, list.clone(), None).await?;
        pairing.list = list;
    }
    if moved || confirm {
        let signed = pairing
            .list
            .confirm(&pairing.machine, &pairing.keys.signing);
        ask(client, Frame::new(Kind::Confirm, signed), Kind::Ok).await?;
    }
    Ok(())
}

async fn save_list(
    daemon: &Daemon,
    machine: &Id,
    list: essorun_core::devices::DeviceList,
    blocked: Option<Blocked>,
) -> Result<(), Error> {
    let machine = machine.clone();
    let saved = daemon
        .hub
        .database
        .change(move |store| store.follow_pairing(&machine, &list, blocked))
        .await?;
    if saved {
        Ok(())
    } else {
        Err(Error::Text("The pairing changed on this machine."))
    }
}

struct Work {
    places: Arc<Semaphore>,
    send: mpsc::UnboundedSender<Ready>,
    results: mpsc::UnboundedReceiver<Ready>,
    ready: VecDeque<Ready>,
}

impl Work {
    fn new() -> Self {
        let (send, results) = mpsc::unbounded_channel();
        Self {
            places: Arc::new(Semaphore::new(MOST_WORKING)),
            send,
            results,
            ready: VecDeque::new(),
        }
    }

    async fn accept(
        &mut self,
        daemon: &Arc<Daemon>,
        pairing: &Pairing,
        bytes: Vec<u8>,
    ) -> Result<(), Error> {
        let mut fields = Fields::new(&bytes);
        let route = fields.array()?;
        let Ok(locked) = LockedCommand::from_bytes(fields.rest()) else {
            return Ok(());
        };
        let machine = pairing.machine.clone();
        let keys = DeviceKeys::from_secret_bytes(&pairing.keys.to_secret_bytes())?;
        let list = pairing.list.clone();
        let to = machine.clone();
        let opened = daemon
            .hub
            .database
            .change(move |store| {
                if !store.pairing_current(&to)? {
                    return Ok(Err(Refused::Removed));
                }
                Ok(locked.open(&keys, &to, &list, Moment::now(), store))
            })
            .await?;
        let until = Instant::now() + limits::ROUTE_LIFE;
        let (id, from, request) = match opened {
            Ok(command) => (command.id, command.from, command.request),
            Err(refused) => {
                let Some(sender) = refused.sender() else {
                    return Ok(());
                };
                if !matches!(refused, Refused::Repeated(_) | Refused::NotSaved(_)) {
                    done(daemon, sender.command.clone()).await;
                }
                let reply = other(&refused);
                self.ready.push_back(Ready {
                    machine,
                    route,
                    until,
                    from: sender.device,
                    answer: Answer {
                        command: sender.command.clone(),
                        reply,
                    },
                    _place: None,
                });
                return Ok(());
            }
        };
        point("remote/command-saved");
        let Ok(place) = self.places.clone().try_acquire_owned() else {
            done(daemon, id.clone()).await;
            self.ready.push_back(Ready {
                machine,
                route,
                until,
                from,
                answer: Answer {
                    command: id,
                    reply: other("the machine is busy. This command did not run"),
                },
                _place: None,
            });
            return Ok(());
        };
        let daemon = daemon.clone();
        let send = self.send.clone();
        tokio::spawn(async move {
            let reply = if matches!(
                request,
                Request::Read { .. } | Request::Follow { .. } | Request::Sessions { .. }
            ) {
                other("read the locked session copy on the server")
            } else {
                daemon.handle(request).await
            };
            point("remote/request-done");
            done(&daemon, id.clone()).await;
            let _ = send.send(Ready {
                machine,
                route,
                until,
                from,
                answer: Answer { command: id, reply },
                _place: Some(place),
            });
        });
        Ok(())
    }
}

async fn done(daemon: &Daemon, id: Id) {
    if daemon
        .hub
        .database
        .change(move |store| store.command_done(&id))
        .await
        .is_err()
    {
        daemon
            .hub
            .warn("A remote command ended, but its receipt could not be saved.".into());
    }
}

struct Ready {
    machine: Id,
    route: [u8; 16],
    until: Instant,
    from: Signer,
    answer: Answer,
    _place: Option<OwnedSemaphorePermit>,
}

impl Ready {
    async fn send(&self, client: &mut Client, pairing: &Pairing) -> Result<(), Error> {
        if !pairing
            .list
            .members()
            .devices()
            .iter()
            .any(|member| member.device.signer == self.from)
        {
            return Ok(());
        }
        let signing = &pairing.keys.signing;
        let lock = |answer: &Answer| answer.lock(signing, &pairing.list, self.from);
        let answer = match lock(&self.answer) {
            Ok(answer) => answer,
            Err(_) => lock(&Answer {
                command: self.answer.command.clone(),
                reply: other(
                    "the command ended, but its answer could not fit. Check its current state",
                ),
            })?,
        };
        let mut body = self.route.to_vec();
        body.extend(answer.to_bytes());
        match ask(client, Frame::new(Kind::Answer, body), Kind::Ok).await {
            Ok(_) | Err(Error::Server(Problem::Missing)) => Ok(()),
            Err(error) => Err(error),
        }
    }
}
