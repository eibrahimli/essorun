//! An optional connection. Losing it never cancels a request that was accepted.

mod copies;
mod moving;
mod pair;
mod wire;

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use essorun_connection::{Backoff, Client, Fields, Frame, Kind, Problem, Role, limits};
use essorun_core::{
    Refused,
    address::ServerAddress,
    api::{CommandOutcome, Moment, Reply, Request, ServerStatus},
    command::{Answer, LockedCommand},
    devices::Kind as MemberKind,
    id::Id,
    keys::{DeviceKeys, Signer},
};
use essorun_store::daemon::{Blocked, Pairing};
use tokio::{
    sync::{Mutex as AsyncMutex, Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::{Instant, sleep, sleep_until},
};

use crate::{
    daemon::{Daemon, other},
    database::Database,
    hub::Hub,
    point,
};

use copies::Copies;
use wire::{Error, Links, Peer};

const MOST_WORKING: usize = 32;
const WAITING_COMMAND_BYTES: usize = 2 * limits::COMMAND;
/// After a new start, or when the server comes from a backup that is older than
/// the pairing.
const UNKNOWN: &str = "The server does not know this machine. If you made a new start there, pair \
    this machine again. If the server came back from an older backup, run \
    sudo essorun-server --folder <path> new-start on the server and essorun setup --new-start on \
    the computer with the latest list. Then pair your other devices and machines again.";

#[derive(Default)]
pub(crate) struct Remote {
    status: Mutex<(Option<ServerStatus>, Option<String>)>,
    changed: watch::Sender<()>,
    pending: tokio::sync::Mutex<Option<Arc<pair::Attempt>>>,
    moving: Arc<AsyncMutex<()>>,
    move_ready: Notify,
    candidate: Mutex<Option<moving::Candidate>>,
    /// The user has not seen the warning about lost commands yet.
    lost_commands: AsyncMutex<bool>,
}

impl Remote {
    pub fn status(&self) -> (Option<ServerStatus>, Option<String>) {
        self.status.lock().unwrap().clone()
    }

    /// Warns when an earlier daemon ended in the middle of a command. Nobody knows
    /// how far it came, and its answer is gone.
    pub async fn tell_lost_commands(&self, hub: &Hub) {
        match hub.database.change(|store| store.lost_commands()).await {
            Ok(0) => {}
            Ok(count) => {
                hub.warn(format!(
                    "{count} remote command(s) lost their receipt. Check the current state before \
                     trying again."
                ));
                *self.lost_commands.lock().await = true;
            }
            Err(_) => hub.warn("The daemon could not check its remote command receipts.".into()),
        }
    }

    /// The warning stays until this daemon ends, and the next one forgets it.
    pub async fn lost_commands_shown(&self, hub: &Hub) {
        let mut pending = self.lost_commands.lock().await;
        if *pending
            && hub
                .database
                .change(|store| store.lost_commands_shown())
                .await
                .is_ok()
        {
            *pending = false;
        }
    }

    fn set_status(&self, db: &Database, status: Option<ServerStatus>, warning: Option<String>) {
        let next = (status, warning);
        let mut current = self.status.lock().unwrap();
        if *current == next {
            return;
        }
        *current = next;
        drop(current);
        db.machine_news.status_changed();
    }
}

fn offline(address: &ServerAddress) -> ServerStatus {
    ServerStatus {
        address: address.without_keys(),
        connected: false,
        pending: None,
    }
}

async fn connect(
    address: &ServerAddress,
    key: &essorun_core::keys::SigningKey,
) -> Result<Client, essorun_connection::Error> {
    #[cfg(debug_assertions)]
    if let Some(proxy) = crate::testing::settings().and_then(|settings| settings.remote_proxy) {
        return Client::connect_through(address, proxy, key).await;
    }
    Client::connect(address, key).await
}

pub(crate) async fn run(daemon: Arc<Daemon>) {
    let remote = &daemon.remote;
    let db = &daemon.hub.database;
    let mut changed = remote.changed.subscribe();
    let mut stopping = daemon.hub.stopping.clone();
    let mut work = Work::new();
    let mut backoff = Backoff::default();
    loop {
        if *stopping.borrow() {
            return;
        }
        remote.save_move(db).await;
        let pairing = db.read(|store| store.pairing()).await;
        let mut pairing = match pairing {
            Ok(Some(pairing)) => pairing,
            result => {
                let warning = result
                    .is_err()
                    .then(|| "The server pairing could not be read.".into());
                remote.set_status(db, None, warning);
                tokio::select! {
                    _ = changed.changed() => {},
                    _ = remote.move_ready.notified() => {},
                    _ = stopping.changed() => return,
                    _ = sleep(backoff.next_delay()), if result.is_err() => {},
                }
                continue;
            }
        };
        if let Some(blocked) = pairing.blocked {
            remote.set_status(
                db,
                Some(offline(&pairing.server)),
                Some(blocked.reason().to_string()),
            );
            tokio::select! {
                _ = changed.changed() => {},
                _ = remote.move_ready.notified() => {},
                _ = stopping.changed() => return,
            }
            continue;
        }
        if pairing.server.keys().is_none() {
            remote.set_status(db, Some(offline(&pairing.server)), Some(
                "This machine needs the full server line from essorun-server address. Run essorun move to keep its pairing and history.".into()
            ));
            tokio::select! {
                _ = changed.changed() => {},
                _ = remote.move_ready.notified() => {},
                _ = stopping.changed() => return,
            }
            continue;
        }
        let connection = tokio::select! {
            result = connect(&pairing.server, &pairing.keys.signing) => result,
            _ = changed.changed() => continue,
            _ = remote.move_ready.notified() => continue,
            _ = stopping.changed() => return,
        };
        let result = match connection {
            Ok(mut client) => {
                let ended = connected(
                    &daemon,
                    &mut client,
                    &mut pairing,
                    &mut work,
                    &mut changed,
                    &mut stopping,
                    &mut backoff,
                )
                .await;
                work.save_arrived(&mut client, &pairing.machine).await;
                ended
            }
            Err(error) => Err(error.into()),
        };
        if matches!(result, Err(Error::MoveReady)) {
            // The wire request already consumed the notification. Save the
            // candidate at the top of the loop without waiting for a retry.
            backoff = Backoff::default();
            continue;
        }
        if let Err(error) = result {
            let warning = if matches!(
                error,
                Error::Wire(essorun_connection::Error::ServerKeyMismatch)
            ) {
                format!("{error} Run essorun move.")
            } else {
                error.to_string()
            };
            remote.set_status(db, Some(offline(&pairing.server)), Some(warning));
        } else {
            // A local pairing change already published its own status.
            backoff = Backoff::default();
            continue;
        }
        tokio::select! {
            _ = sleep(backoff.next_delay()) => {},
            _ = changed.changed() => backoff = Backoff::default(),
            _ = remote.move_ready.notified() => backoff = Backoff::default(),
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
        return Err(Error::Text(UNKNOWN));
    }
    let mut peer = Peer::new(client, Some(&daemon.remote.move_ready));
    follow(daemon, &mut peer, pairing, true).await?;
    save_door(daemon, peer.client, pairing, true).await?;
    let mut copies = Copies::new(daemon, &mut peer, &pairing.machine).await?;
    loop {
        let counts = |machine: &Id, until| *machine == pairing.machine && until > Instant::now();
        work.arrived.retain(|one| counts(&one.machine, one.until));
        work.ready.retain(|one| counts(&one.machine, one.until));
        work.busy.retain(|(_, one)| counts(&one.machine, one.until));
        work.try_again();
        let next_try = work.next_try();
        tokio::select! {
            biased;
            _ = stopping.changed() => return Ok(()),
            _ = changed.changed() => return Ok(()),
            _ = daemon.remote.move_ready.notified() => {
                if daemon.remote.save_move(&daemon.hub.database).await {
                    return Ok(());
                }
            }
            event = peer.client.receive(), if work.has_room() => {
                let event = event?;
                match event.kind {
                    Kind::MembersChanged => {
                        // The server also announces the same list on login.
                        if follow(daemon, &mut peer, pairing, true).await? {
                            *backoff = Backoff::default();
                        }
                    }
                    Kind::ForwardCommand => {
                        if !work.arrive(&pairing.machine, event.body) {
                            return Err(Error::Text("The waiting remote commands exceeded their byte limit. The connection was closed."));
                        }
                    }
                    Kind::InventoryPage => {},
                    Kind::DoorKey => save_door(daemon, peer.client, pairing, false).await?,
                    _ => return Err(essorun_connection::Error::Invalid.into()),
                }
            },
            _ = std::future::ready(()), if !work.arrived.is_empty() => {
                follow(daemon, &mut peer, pairing, false).await?;
                if let Some(command) = work.arrived.front() {
                    let (route, bytes) = (command.route, command.bytes.clone());
                    work.accept(daemon, pairing, route, &bytes).await?;
                    work.arrived.pop_front();
                }
            }
            result = work.results.recv() => {
                if let Some(result) = result {
                    work.ready.push_back(result);
                }
            }
            _ = std::future::ready(()), if !work.ready.is_empty() => {
                follow(daemon, &mut peer, pairing, false).await?;
                if let Some(answer) = work.ready.front() {
                    match answer.send(daemon, &mut peer, pairing).await {
                        Ok(()) => drop(work.ready.pop_front()),
                        Err(Error::Server(Problem::Busy)) => work.send_later(),
                        Err(error) => return Err(error),
                    }
                    *backoff = Backoff::default();
                }
            }
            () = async { sleep_until(next_try.unwrap()).await }, if next_try.is_some() => {}
            _ = copies.due(&daemon.hub.news) => {
                if copies.step(daemon, &mut peer, pairing).await? {
                    *backoff = Backoff::default();
                }
                daemon.remote.set_status(&daemon.hub.database, Some(ServerStatus {
                    address: pairing.server.without_keys(),
                    connected: true,
                    pending: Some(copies.pending()),
                }), copies.warning());
            }
        }
    }
}

async fn follow(
    daemon: &Daemon,
    peer: &mut Peer<'_>,
    pairing: &mut Pairing,
    confirm: bool,
) -> Result<bool, Error> {
    let links = Links::read(peer, pairing.list.number()).await?;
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
        // This can end by itself: the server gets what it lacks, or this program
        // is updated. Until then the machine takes no command either.
        Err(error @ (Refused::Older | Refused::UnknownVersion)) => return Err(error.into()),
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
        peer.ask(Frame::new(Kind::Confirm, signed), Kind::Ok)
            .await?;
    }
    Ok(moved)
}

async fn save_door(
    daemon: &Daemon,
    client: &Client,
    pairing: &mut Pairing,
    login: bool,
) -> Result<(), Error> {
    let Some(door) = client.door_update() else {
        return Ok(());
    };
    // A verified fresh login can be to a restored server with an older door
    // revision. On a live socket, only take newer notices.
    if !login && door.revision <= pairing.door_revision {
        return Ok(());
    }
    let next = door.apply(&pairing.server)?;
    if next == pairing.server && door.revision == pairing.door_revision {
        return Ok(());
    }
    let machine = pairing.machine.clone();
    let before = pairing.server.clone();
    let before_revision = pairing.door_revision;
    let after = next.clone();
    let revision = door.revision;
    let saved = daemon
        .hub
        .database
        .change(move |store| {
            store.update_pairing_address(&machine, &before, before_revision, &after, revision)
        })
        .await?;
    if !saved {
        return Err(Error::Text("The pairing changed on this machine."));
    }
    pairing.server = next;
    pairing.door_revision = revision;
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

/// The commands on their way. It outlives a connection.
struct Work {
    places: Arc<Semaphore>,
    arrived: VecDeque<Arrived>,
    send: mpsc::UnboundedSender<Ready>,
    results: mpsc::UnboundedReceiver<Ready>,
    ready: VecDeque<Ready>,
    /// The server had no room for these, and when to try again. They take no
    /// place from other work. The server lets each device have only a few open
    /// commands here, and no answer stays longer than its route.
    busy: Vec<(Instant, Ready)>,
}

/// A command that nobody looked at yet. When the connection ends now, the next
/// one goes on with it, and the device gets its answer. The command still counts
/// only as long as the device said.
struct Arrived {
    machine: Id,
    route: [u8; 16],
    until: Instant,
    bytes: Vec<u8>,
}

impl Work {
    fn new() -> Self {
        let (send, results) = mpsc::unbounded_channel();
        Self {
            places: Arc::new(Semaphore::new(MOST_WORKING)),
            arrived: VecDeque::new(),
            send,
            results,
            ready: VecDeque::new(),
            busy: Vec::new(),
        }
    }

    /// There is room for one more command of any size.
    fn has_room(&self) -> bool {
        self.arrived.len() + self.ready.len() < MOST_WORKING
            && self.arrived_bytes() <= WAITING_COMMAND_BYTES - limits::COMMAND
    }

    fn arrived_bytes(&self) -> usize {
        self.arrived.iter().map(|one| one.bytes.capacity()).sum()
    }

    /// Puts the answer in front aside. Its command is done, so another one can
    /// have its place.
    fn send_later(&mut self) {
        if let Some(mut answer) = self.ready.pop_front() {
            answer._place = None;
            let next = Instant::now() + answer.pause.next_delay();
            self.busy.push((next, answer));
        }
    }

    fn next_try(&self) -> Option<Instant> {
        self.busy.iter().map(|(at, _)| *at).min()
    }

    fn try_again(&mut self) {
        let now = Instant::now();
        let due = self.busy.extract_if(.., |(at, _)| *at <= now);
        self.ready.extend(due.map(|(_, answer)| answer));
    }

    fn arrive(&mut self, machine: &Id, mut bytes: Vec<u8>) -> bool {
        let used = self.arrived_bytes();
        if used.saturating_add(bytes.capacity()) > WAITING_COMMAND_BYTES {
            return false;
        }
        let mut fields = Fields::new(&bytes);
        // Without a route nobody could get an answer.
        if let Ok(route) = fields.array() {
            bytes.drain(..16);
            self.arrived.push_back(Arrived {
                machine: machine.clone(),
                route,
                until: Instant::now() + limits::ROUTE_LIFE,
                bytes,
            });
        }
        true
    }

    /// Takes what this connection still has, before it is given up.
    /// Only commands carry over. A late door key belongs to the old address.
    async fn save_arrived(&mut self, client: &mut Client, machine: &Id) {
        for _ in 0..=limits::CLIENT_NEWS {
            if self.arrived.len() >= 2 * MOST_WORKING {
                return;
            }
            tokio::select! {
                biased;
                event = client.receive() => match event {
                    Ok(event) if event.kind == Kind::ForwardCommand => {
                        if !self.arrive(machine, event.body) { return; }
                    }
                    Ok(_) => {}
                    Err(_) => return,
                },
                () = std::future::ready(()) => return,
            }
        }
    }

    async fn accept(
        &mut self,
        daemon: &Arc<Daemon>,
        pairing: &Pairing,
        route: [u8; 16],
        bytes: &[u8],
    ) -> Result<(), Error> {
        let Ok(locked) = LockedCommand::from_bytes(bytes) else {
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
                let reply = if matches!(refused, Refused::Repeated(_)) {
                    Reply::Problem(essorun_core::api::Problem::with_outcome(
                        CommandOutcome::Repeated,
                        &refused,
                    ))
                } else {
                    Reply::Problem(essorun_core::api::Problem::NotApplied {
                        text: refused.to_string(),
                    })
                };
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
                    pause: Backoff::default(),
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
                    reply: Reply::Problem(essorun_core::api::Problem::NotApplied {
                        text: "the machine is busy. This command did not run".into(),
                    }),
                },
                _place: None,
                pause: Backoff::default(),
            });
            return Ok(());
        };
        // The signed list says what the sender is. It was just checked that the
        // sender is in it.
        let mut devices = pairing.list.members().devices().iter();
        let device = devices.find(|member| member.device.signer == from);
        let kind = device.map_or(MemberKind::Phone, |member| member.kind);
        let daemon = daemon.clone();
        let send = self.send.clone();
        tokio::spawn(async move {
            let reply = match request {
                Request::Watch => other(
                    "Watch is only available on the local socket. Read the locked session copies on the server",
                ),
                Request::Read { .. } | Request::Follow { .. } | Request::Sessions { .. } => {
                    other("read the locked session copy on the server")
                }
                Request::AddProject(_)
                | Request::ChangeProject(_)
                | Request::RemoveProject { .. } => {
                    Reply::Problem(essorun_core::api::Problem::NotApplied {
                        text: "manage project folders on the machine that owns them".into(),
                    })
                }
                request => daemon.handle(kind, request).await,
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
                pause: Backoff::default(),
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
    /// For an answer that the server had no room for.
    pause: Backoff,
}

impl Ready {
    async fn send(
        &self,
        daemon: &Daemon,
        peer: &mut Peer<'_>,
        pairing: &Pairing,
    ) -> Result<(), Error> {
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
        let (answer, carries_status) = match lock(&self.answer) {
            Ok(answer) => (
                answer,
                matches!(self.answer.reply, essorun_core::api::Reply::Status(_)),
            ),
            Err(essorun_core::CannotLock::TooLarge) => (
                lock(&Answer {
                    command: self.answer.command.clone(),
                    reply: Reply::Problem(essorun_core::api::Problem::with_outcome(
                        CommandOutcome::AnswerTooLarge,
                        "the command ended, but its answer could not fit. Check its current state",
                    )),
                })?,
                false,
            ),
            Err(error) => return Err(error.into()),
        };
        let mut body = self.route.to_vec();
        body.extend(answer.to_bytes());
        match peer.ask(Frame::new(Kind::Answer, body), Kind::Ok).await {
            Ok(_) => {
                if carries_status {
                    daemon.remote.lost_commands_shown(&daemon.hub).await;
                }
                Ok(())
            }
            Err(Error::Server(Problem::Missing)) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[test]
fn pending_commands_have_a_byte_budget() {
    let mut work = Work::new();
    let machine = Id::random();
    for _ in 0..4 {
        work.arrive(&machine, vec![0; limits::COMMAND - 1]);
    }
    assert_eq!(work.arrived.len(), 2);
    assert!(
        work.arrived
            .iter()
            .map(|one| one.bytes.capacity())
            .sum::<usize>()
            <= WAITING_COMMAND_BYTES
    );
}

#[test]
fn busy_answers_take_no_places_and_wait_longer_each_time() {
    let mut work = Work::new();
    let all = MOST_WORKING + 8;
    for _ in 0..all {
        let place = work.places.clone().try_acquire_owned().unwrap();
        work.ready.push_back(Ready {
            machine: Id::random(),
            route: [1; 16],
            until: Instant::now() + limits::ROUTE_LIFE,
            from: essorun_core::keys::SigningKey::random().signer(),
            answer: Answer {
                command: Id::random(),
                reply: Reply::Done,
            },
            _place: Some(place),
            pause: Backoff::default(),
        });
        work.send_later();
    }
    assert!(work.has_room() && work.ready.is_empty());
    assert_eq!(work.places.available_permits(), MOST_WORKING);
    let mut wait = std::time::Duration::ZERO;
    for _ in 0..4 {
        work.try_again();
        assert!(work.ready.is_empty(), "an answer came back too early");
        let next = work.next_try().unwrap() - Instant::now();
        assert!(next > wait);
        wait = next;
        for (at, _) in &mut work.busy {
            *at = Instant::now();
        }
        work.try_again();
        assert_eq!(work.ready.len(), all);
        for _ in 0..all {
            work.send_later();
        }
    }
}
