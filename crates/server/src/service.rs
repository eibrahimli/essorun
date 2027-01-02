//! Owns the live roles and transitions. No socket operation waits in this lock.

mod admission;
mod first;
mod pairing;
mod requests;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    net::IpAddr,
    sync::Arc,
    time::Duration,
};

use essorun_connection::{
    Frame, Kind, Problem, Role, State,
    door::{self, DoorUpdate},
    limits as wire, login,
};
use essorun_core::{
    address::ServerAddress,
    devices::Kind as MemberKind,
    id::Id,
    keys::Signer,
    members::{Role as CoreRole, ServerState},
    pairing::StartCode,
};
use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};

use self::admission::{
    Admission, Pool, Socket, address_group, canonical_address, network_group, place, wide_group,
};

use crate::{
    db::Db,
    limits,
    locked::{Identity, UsedDoors},
    peers::{FrameMemory, Outbox, SendError},
};

pub(crate) use first::FirstPlace;
use first::Lane;
use pairing::Pair;

pub(crate) const KEY_MISMATCH: &str = "The database has a different server key from the saved marker. Network access is closed. Run essorun-server new-server-key here or bring back the matching database.\n";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    Unknown,
    Device(Id),
    Machine(Id),
    Words,
    LetIn,
    Removed,
}

impl Access {
    pub fn role(&self) -> Role {
        match self {
            Self::Unknown => Role::Unknown,
            Self::Device(_) => Role::Device,
            Self::Machine(_) => Role::Machine,
            Self::Words => Role::Words,
            Self::LetIn => Role::LetIn,
            Self::Removed => Role::Removed,
        }
    }

    pub fn known(&self) -> bool {
        matches!(self, Self::Device(_) | Self::Machine(_))
    }

    fn from(state: Option<&ServerState>, signer: Signer) -> Self {
        match Self::with_recovery(state, signer) {
            Self::Words | Self::LetIn => Self::Unknown,
            access => access,
        }
    }

    fn with_recovery(state: Option<&ServerState>, signer: Signer) -> Self {
        match state.and_then(|state| state.role(signer)) {
            None => Self::Unknown,
            Some(CoreRole::Device(id)) => Self::Device(id.clone()),
            Some(CoreRole::Machine(id)) => Self::Machine(id.clone()),
            Some(CoreRole::Words) => Self::Words,
            Some(CoreRole::LetIn(_)) => Self::LetIn,
            Some(CoreRole::Removed) => Self::Removed,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Phone,
    Machine,
    Computer,
}

impl Rank {
    fn share(self) -> usize {
        match self {
            Self::Phone => limits::PHONE_CONNECTIONS,
            Self::Machine => 1,
            Self::Computer => limits::COMPUTER_CONNECTIONS,
        }
    }
}

struct Peer {
    signer: Signer,
    access: Access,
    rank: Option<Rank>,
    checking_address: bool,
    out: Outbox,
    start_binding: Option<login::StartBinding>,
    setup: Option<(u64, Access)>,
    waiting_for_pair: Option<Id>,
    since: Instant,
    last_read: Instant,
    confirmed: Option<[u8; 32]>,
}

struct Route {
    device: u64,
    signer: Signer,
    machine: Id,
    until: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartMode {
    First,
    New,
    Restore,
}

struct Proposal {
    peer: u64,
    state: ServerState,
    signer: Signer,
    phone: bool,
}

struct Stage {
    peer: u64,
    state: ServerState,
    used: usize,
}

type ApprovalMessages = (u64, mpsc::Receiver<String>, watch::Receiver<()>);

struct Approval {
    ticket: u64,
    code: StartCode,
    mode: StartMode,
    show: mpsc::Sender<String>,
    proposal: Option<Proposal>,
    staged: HashMap<Signer, Stage>,
    turned_away: watch::Sender<()>,
    declined: HashSet<Signer>,
    until: Instant,
}

pub(crate) struct Service {
    pub(crate) frame_memory: Arc<FrameMemory>,
    db: Db,
    members: Option<ServerState>,
    restoring: bool,
    serial: u64,
    sockets: HashMap<u64, Socket>,
    peers: HashMap<u64, Peer>,
    admission: Admission,
    door: watch::Sender<DoorUpdate>,
    identity: watch::Sender<Option<Arc<Identity>>>,
    used_doors: UsedDoors,
    first: [Lane; 2],
    no_door_rate: [limits::Bucket; 2],
    let_in_try: Option<Instant>,
    refused_starts: u64,
    pairs: HashMap<Id, Pair>,
    routes: HashMap<[u8; 16], Route>,
    changes: VecDeque<(Instant, Signer)>,
    approval: Option<Approval>,
}

impl Service {
    pub fn load(db: Db) -> io::Result<Self> {
        let (members, restoring) = db.load()?;
        let (door, _) = watch::channel(db.door()?);
        Ok(Self {
            frame_memory: Arc::new(FrameMemory::new()),
            db,
            members,
            restoring,
            serial: 0,
            sockets: HashMap::new(),
            peers: HashMap::new(),
            admission: Admission::new(),
            door,
            identity: watch::Sender::new(None),
            used_doors: UsedDoors::default(),
            first: [Lane::default(), Lane::default()],
            no_door_rate: [limits::Bucket::new(), limits::Bucket::new()],
            let_in_try: None,
            refused_starts: 0,
            pairs: HashMap::new(),
            routes: HashMap::new(),
            changes: VecDeque::new(),
            approval: None,
        })
    }

    fn next(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    pub fn door_updates(&self) -> watch::Receiver<DoorUpdate> {
        self.door.subscribe()
    }

    pub fn use_identity(&mut self, identity: Option<Identity>) {
        self.identity.send_replace(identity.map(Arc::new));
    }

    pub fn identity_updates(&self) -> watch::Receiver<Option<Arc<Identity>>> {
        self.identity.subscribe()
    }

    pub fn identity(&self) -> Option<Arc<Identity>> {
        self.identity.borrow().clone()
    }

    pub fn address(&self, endpoint: ServerAddress) -> Option<ServerAddress> {
        Some(endpoint.with_keys(self.identity()?.pin, self.door.borrow().key.clone()))
    }

    pub fn rotate_identity(&mut self) -> io::Result<()> {
        let (identity, door) = self.db.replace_identity()?;
        // The same lock assigns the first-message place and its TLS key. Drop
        // those places and all later login places before publishing the new key.
        self.first = [Lane::default(), Lane::default()];
        self.approval = None;
        self.pairs.clear();
        let old: Vec<_> = self.sockets.keys().copied().collect();
        for id in old {
            self.disconnect(id);
        }
        self.used_doors = UsedDoors::default();
        self.door.send_replace(door);
        self.use_identity(Some(identity));
        Ok(())
    }

    pub fn rotate_door(&mut self) -> io::Result<()> {
        let door = self.db.rotate_door()?;
        if let Some(ticket) = self.approval.as_ref().map(|approval| approval.ticket) {
            self.cancel_approval(ticket);
        }
        self.used_doors = UsedDoors::default();
        // Retire places granted by the old key, including handshakes that
        // have yet to prove a device key. Authenticated members can stay.
        let stale: Vec<_> = self
            .sockets
            .iter()
            .filter_map(|(&id, socket)| {
                (socket.door && !self.peers.get(&id).is_some_and(|peer| peer.access.known()))
                    .then_some(id)
            })
            .collect();
        for id in stale {
            self.disconnect(id);
        }
        self.door.send_replace(door);
        Ok(())
    }

    pub fn begin_hello(&mut self, source: IpAddr) -> Option<FirstPlace> {
        let address = canonical_address(source);
        let group = address_group(address);
        let now = Instant::now();
        let recent = self.admission.is_recent_address(address, now);
        let per_group =
            if self.first.iter().map(|lane| lane.len).sum::<usize>() < limits::FIRST_TOTAL / 2 {
                limits::FIRST_PER_GROUP
            } else {
                limits::FIRST_PER_GROUP_BUSY
            };
        for (allowed, reserved, group, capacity, per_group) in [
            (
                recent,
                true,
                address,
                limits::FIRST_RECENT,
                limits::FIRST_RECENT_PER_GROUP,
            ),
            (true, false, group, limits::FIRST_MESSAGES, per_group),
        ] {
            if allowed
                && self.first[usize::from(reserved)]
                    .below_share(group, reserved, per_group, capacity)
                && (reserved || self.admission.open_group(group, now).is_some())
            {
                let id = self.next();
                let (place, evicted) =
                    self.first[usize::from(reserved)].insert(group, id, reserved, capacity);
                self.admission.counts.pushed_out += u64::from(evicted);
                return Some(place);
            }
        }
        self.admission.counts.refused += 1;
        None
    }

    pub fn end_hello(&mut self, place: &FirstPlace) -> bool {
        self.first[usize::from(place.reserved)].end(place)
    }

    pub fn refused_hello(&mut self) {
        self.admission.counts.refused += 1;
    }

    pub fn accept_hello(
        &mut self,
        address: IpAddr,
        name: Option<&str>,
        reserved_first: bool,
    ) -> Option<(u64, watch::Receiver<()>, bool)> {
        let group = address_group(address);
        let quota = wide_group(group);
        let good = door::seconds().is_ok_and(|seconds| {
            self.used_doors
                .check(name, &self.door.borrow().key, seconds, quota)
        });
        self.admission.counts.no_door += u64::from(!good);
        self.accept_with_door(address, good, reserved_first)
            .map(|(id, close)| (id, close, good))
    }

    #[cfg(test)]
    pub fn accept(&mut self, address: IpAddr) -> Option<(u64, watch::Receiver<()>)> {
        let place = self.begin_hello(address)?;
        self.end_hello(&place);
        self.accept_with_door(address, true, place.reserved)
    }

    fn accept_with_door(
        &mut self,
        address: IpAddr,
        door: bool,
        reserved_first: bool,
    ) -> Option<(u64, watch::Receiver<()>)> {
        let address = canonical_address(address);
        let now = Instant::now();
        let admitted = if door {
            self.admit(address, now, reserved_first)
        } else {
            self.admit_no_door(address, now)
        };
        if admitted.is_none() {
            self.admission.counts.refused += 1;
        }
        admitted
    }

    fn admit_no_door(
        &mut self,
        address: IpAddr,
        now: Instant,
    ) -> Option<(u64, watch::Receiver<()>)> {
        let group = address_group(address);
        let shared = network_group(group);
        let recent = self.admission.is_recent_address(address, now);
        for (allowed, reserved, place_group, rate) in [
            (recent, true, address, limits::NO_DOOR_RECENT_OPENS),
            (true, false, shared, limits::NO_DOOR_OPENS),
        ] {
            let lane = usize::from(reserved);
            if !allowed || !self.no_door_rate[lane].can_take(now, rate) {
                continue;
            }
            let pool = Pool::NoDoor(reserved);
            // Keep the last two credits for groups with no tentative socket.
            // Otherwise a steady flood can spend each refill before a cold login.
            if !reserved
                && !self.no_door_rate[lane].can_take_leaving(now, rate, 2)
                && self
                    .sockets
                    .values()
                    .any(|socket| socket.pool == pool && socket.place_group() == place_group)
            {
                continue;
            }
            let Some(victim) = self.place(place_group, pool, None, now) else {
                continue;
            };
            if !reserved
                && self
                    .admission
                    .open_no_door(wide_group(group), now)
                    .is_none()
            {
                continue;
            }
            self.no_door_rate[lane].take(now, rate).ok()?;
            if let Some(old) = victim {
                self.displace(old);
            }
            return Some(self.remember_socket(address, group, pool, now, false));
        }
        None
    }

    fn admit(
        &mut self,
        address: IpAddr,
        now: Instant,
        reserved_first: bool,
    ) -> Option<(u64, watch::Receiver<()>)> {
        let group = address_group(address);
        let reserved = self
            .admission
            .recent_signers(address, now)
            .find_map(|signer| {
                self.place(address, Pool::Recent(signer), None, now)
                    .map(|victim| (signer, victim))
            });
        let (pool, victim) = if let Some((signer, victim)) = reserved {
            self.admission.open_reserved(signer, now)?;
            (Pool::Recent(signer), victim)
        } else {
            if !self.admission.shared_available(now) {
                return None;
            }
            let victim = self.place(group, Pool::Stranger, None, now)?;
            // A remembered first-message place skips the group charge.
            // Pay it once if the connection falls back to a shared login.
            if reserved_first {
                self.admission.open_group(group, now)?;
            }
            self.admission.open_shared(now)?;
            (Pool::Stranger, victim)
        };
        if let Some(old) = victim {
            self.displace(old);
        }
        Some(self.remember_socket(address, group, pool, now, true))
    }

    fn remember_socket(
        &mut self,
        address: IpAddr,
        group: IpAddr,
        pool: Pool,
        now: Instant,
        door: bool,
    ) -> (u64, watch::Receiver<()>) {
        let peer = self.next();
        let (close, receiver) = watch::channel(());
        self.sockets.insert(
            peer,
            Socket {
                address,
                group,
                pool,
                since: now,
                door,
                _close: close,
            },
        );
        (peer, receiver)
    }

    fn place(
        &self,
        group: IpAddr,
        pool: Pool,
        replacing: Option<u64>,
        now: Instant,
    ) -> Option<Option<u64>> {
        let proven = self.proven_strangers();
        place(
            &self.sockets,
            group,
            pool,
            |id| {
                self.approval_holds(id, now).is_some()
                    || proven.contains(&id)
                    || self
                        .peers
                        .get(&id)
                        .and_then(|peer| peer.waiting_for_pair.as_ref())
                        .and_then(|slot| self.pairs.get(slot))
                        .is_some_and(|pair| pair.invited(id, now))
            },
            replacing,
            now,
            |id| self.peers.contains_key(&id),
        )
    }

    /// Count shown and staged proposals first, then protect the oldest proofs.
    /// A proposal already holds its place and uses part of the proof allowance.
    fn proven_strangers(&self) -> Vec<u64> {
        let now = Instant::now();
        let mut proven: Vec<_> = self
            .peers
            .iter()
            .filter(|(_, peer)| peer.rank.is_none() && self.has_setup(peer))
            .map(|(&id, _)| id)
            .collect();
        proven.sort_unstable_by_key(|&id| (self.approval_holds(id, now).is_none(), id));
        proven.truncate(limits::PROVEN_STRANGERS);
        proven
    }

    fn approval_holds(&self, id: u64, now: Instant) -> Option<Instant> {
        let approval = self
            .approval
            .as_ref()
            .filter(|approval| now < approval.until)?;
        (approval.proposal.as_ref().is_some_and(|p| p.peer == id)
            || approval.staged.values().any(|stage| stage.peer == id))
        .then_some(approval.until)
    }

    /// The claimed key decides the delay only. A proof must verify before the
    /// caller can take a signed-in place or refresh a remembered address.
    pub fn proof_delay(&mut self, peer: u64, claimed: Option<Signer>) -> Option<Duration> {
        let socket = self.sockets.get(&peer)?;
        let group = socket.group;
        let now = Instant::now();
        if !socket.door {
            return claimed
                .map(|signer| Access::from(self.members.as_ref(), signer))
                .filter(|access| access.known() || *access == Access::Removed)
                .map(|_| Duration::ZERO);
        }
        if claimed.is_some_and(|signer| Access::from(self.members.as_ref(), signer).known()) {
            return Some(self.admission.known_delay(group, now));
        }
        self.admission.stranger_delay(group, now)
    }

    pub fn failed_proof(&mut self, id: u64) {
        if let Some(socket) = self.sockets.get(&id).filter(|socket| socket.door) {
            self.admission.failed_proof(socket.group, Instant::now());
        }
    }

    pub fn received(&mut self, id: u64, now: Instant) {
        if let Some(peer) = self.peers.get_mut(&id) {
            peer.last_read = now;
        }
    }

    pub fn bind_start(&mut self, id: u64, binding: login::StartBinding) {
        self.peers.get_mut(&id).unwrap().start_binding = Some(binding);
    }

    fn prove_start(&mut self, id: u64, proof: &[u8]) -> Result<(), Problem> {
        let peer = self.peers.get_mut(&id).unwrap();
        let approval = self.approval.as_ref().filter(|approval| {
            !peer.checking_address
                && Instant::now() < approval.until
                && !approval.show.is_closed()
                && !approval.declined.contains(&peer.signer)
        });
        if let Some(binding) = &peer.start_binding
            && binding.accepts(approval.map(|approval| &approval.code), proof)
            && let Some(approval) = approval
        {
            peer.setup = Some((
                approval.ticket,
                Access::with_recovery(self.members.as_ref(), peer.signer),
            ));
            // Only a proof ends an earlier proven connection of the same key.
            // A proposal stays on the screen until this one sends it again.
            if peer.rank.is_none() {
                let signer = peer.signer;
                let earlier: Vec<_> = self
                    .peers
                    .iter()
                    .filter(|&(&other, peer)| {
                        other != id && peer.signer == signer && self.has_setup(peer)
                    })
                    .map(|(&other, _)| other)
                    .collect();
                for other in earlier {
                    self.displace(other);
                }
            }
            return Ok(());
        }
        self.refused_starts += 1;
        Err(Problem::Forbidden)
    }

    pub fn login_problem(&self, signer: Signer, problem: Problem) -> Option<Problem> {
        let access = Access::from(self.members.as_ref(), signer);
        match access {
            Access::Device(_) | Access::Machine(_) => Some(match problem {
                Problem::DiskFull | Problem::Storage | Problem::Closed => problem,
                _ => Problem::Busy,
            }),
            Access::Removed => Some(Problem::Removed),
            _ => None,
        }
    }

    pub fn refused_login(&mut self, id: u64) {
        if self.sockets.contains_key(&id) {
            self.admission.counts.refused += 1;
        }
    }

    pub fn attach_address_check(
        &mut self,
        id: u64,
        signer: Signer,
        out: Outbox,
    ) -> Result<Access, Problem> {
        let socket = self.sockets.get(&id).ok_or(Problem::Closed)?;
        let access = Access::from(self.members.as_ref(), signer);
        match access {
            Access::Machine(_) if self.restoring => return Err(Problem::Closed),
            Access::Machine(_) => {}
            Access::Removed => return Err(Problem::Removed),
            Access::Unknown if socket.door => {}
            _ => return Err(Problem::Forbidden),
        }
        if self
            .peers
            .values()
            .any(|peer| peer.checking_address && peer.signer == signer)
        {
            return Err(Problem::Busy);
        }
        // Keep the tentative place. A check can read links only, and cannot
        // replace a signed-in machine or receive its inventory or commands.
        let now = Instant::now();
        self.peers.insert(
            id,
            Peer {
                signer,
                access: access.clone(),
                rank: None,
                checking_address: true,
                out,
                start_binding: None,
                setup: None,
                waiting_for_pair: None,
                since: now,
                last_read: now,
                confirmed: None,
            },
        );
        Ok(access)
    }

    pub fn attach(&mut self, id: u64, signer: Signer, out: Outbox) -> Result<Access, Problem> {
        let socket = self.sockets.get(&id).ok_or(Problem::Closed)?;
        let address = socket.address;
        let group = socket.group;
        let pool = socket.pool;
        let now = Instant::now();
        let access = Access::from(self.members.as_ref(), signer);
        if !socket.door && !access.known() {
            return Err(if access == Access::Removed {
                Problem::Removed
            } else {
                Problem::Forbidden
            });
        }
        let rank = match access {
            Access::Device(_) => {
                let kind =
                    requests::device_kind(self.members.as_ref().ok_or(Problem::Closed)?, signer)?;
                Some(if kind == MemberKind::Computer {
                    Rank::Computer
                } else {
                    Rank::Phone
                })
            }
            Access::Machine(_) => Some(Rank::Machine),
            _ => None,
        };
        let share = rank.map_or(1, Rank::share);
        let mut count = 0;
        let mut oldest = None;
        let needs_silence = matches!(rank, Some(Rank::Phone | Rank::Computer));
        for (&other, peer) in self
            .peers
            .iter()
            .filter(|(_, peer)| peer.signer == signer && !peer.checking_address)
            // A login proves the key only. The recovery words can be with
            // somebody else, so it leaves a connection that proved the code.
            .filter(|(_, peer)| rank.is_some() || !self.has_setup(peer))
        {
            count += 1;
            if (!needs_silence || now.duration_since(peer.last_read) >= limits::REPLACE_AFTER)
                && self.approval_holds(other, now).is_none()
            {
                oldest = Some(oldest.map_or(other, |id: u64| id.min(other)));
            }
        }
        let displaced = if count >= share {
            Some(oldest.ok_or(if rank.is_some() {
                Problem::Busy
            } else {
                Problem::Closed
            })?)
        } else if let Some(rank) = rank
            && self
                .peers
                .values()
                .filter(|peer| peer.rank.is_some())
                .count()
                >= limits::KNOWN_CONNECTIONS
        {
            Some(
                self.known_victim(signer, count + 1, rank, now)
                    .ok_or(Problem::Busy)?,
            )
        } else {
            None
        };
        let shared_victim = if rank.is_none() && matches!(pool, Pool::Recent(_)) {
            self.place(group, Pool::Stranger, displaced, now)
                .ok_or(Problem::Busy)?
        } else {
            None
        };
        if let Access::Machine(machine) = &access
            && !self.restoring
        {
            let first = self.db.inventory(machine, "", false)?;
            out.send(Frame::new(Kind::InventoryPage, first), true)?;
        }
        // Computers and phones at their own limit can reclaim silent sockets.
        // Machines always replace their one connection.
        for old in displaced.into_iter().chain(shared_victim) {
            self.displace(old);
        }
        self.sockets.get_mut(&id).unwrap().pool = if rank.is_some() {
            self.admission.remember(signer, address);
            Pool::Known
        } else {
            Pool::Stranger
        };
        self.peers.insert(
            id,
            Peer {
                signer,
                access: access.clone(),
                rank,
                checking_address: false,
                out,
                start_binding: None,
                setup: None,
                waiting_for_pair: None,
                since: now,
                last_read: now,
                confirmed: None,
            },
        );
        if access.known() && !self.restoring {
            self.peers[&id].out.mark(self.head_news())?;
        }
        if matches!(access, Access::Device(_)) && !self.restoring {
            let present = self
                .peers
                .values()
                .filter_map(|peer| match &peer.access {
                    Access::Machine(machine) if peer.confirmed.is_some() => Some(machine.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let mut online = Vec::new();
            for machine in present {
                online.extend_from_slice(machine.as_str().as_bytes());
            }
            self.send(id, Frame::new(Kind::OnlineMachines, online));
        }
        if access.known() {
            crate::log(format_args!("Peer connected as {:?}.", access.role()));
        }
        Ok(access)
    }

    fn known_victim(&self, incoming: Signer, size: usize, rank: Rank, now: Instant) -> Option<u64> {
        let mut shares = HashMap::<Signer, (usize, Rank, Option<u64>)>::new();
        for (&id, peer) in &self.peers {
            if let Some(rank) = peer.rank.filter(|_| peer.signer != incoming) {
                let share = shares.entry(peer.signer).or_insert((0, rank, None));
                share.0 += 1;
                if self.approval_holds(id, now).is_none() {
                    share.2 = Some(share.2.map_or(id, |oldest| oldest.min(id)));
                }
            }
        }
        // Compare with the newcomer's share including the incoming socket.
        // On equal shares, only a higher rank may take a place.
        shares
            .into_values()
            .filter_map(|(used, held_rank, oldest)| Some((used, held_rank, oldest?)))
            .filter(|&(used, held_rank, _)| used > size || (used == size && rank > held_rank))
            .min_by_key(|&(used, held_rank, oldest)| (std::cmp::Reverse(used), held_rank, oldest))
            .map(|(_, _, oldest)| oldest)
    }

    pub fn disconnect(&mut self, id: u64) {
        self.sockets.remove(&id);
        self.cut(id);
    }

    fn displace(&mut self, id: u64) {
        self.admission.counts.pushed_out += 1;
        self.disconnect(id);
    }

    fn cut(&mut self, id: u64) {
        let Some(peer) = self.peers.remove(&id) else {
            return;
        };
        self.pair_disconnected(id, peer.waiting_for_pair);
        if peer.rank.is_some() {
            let still_open = self
                .peers
                .iter()
                .filter(|(_, other)| other.signer == peer.signer && other.rank.is_some())
                .max_by_key(|&(&id, other)| (other.since, id))
                .map(|(&id, _)| self.sockets[&id].address);
            self.admission
                .ended(peer.signer, still_open, Instant::now());
        }
        self.routes.retain(|_, route| route.device != id);
        if let Some(approval) = self.approval.as_mut()
            && approval
                .staged
                .get(&peer.signer)
                .is_some_and(|stage| stage.peer == id)
        {
            approval.staged.remove(&peer.signer);
        }
        if let Access::Machine(machine) = &peer.access
            && peer.confirmed.is_some()
            && !self.restoring
        {
            self.machine_news(machine, false);
        }
        if peer.access.known() {
            crate::log(format_args!("Peer disconnected."));
        }
    }

    fn fence(&mut self, all: bool) {
        self.admission
            .retain_known(|signer| Access::from(self.members.as_ref(), signer).known());
        // Remove every changed peer before enqueuing even a presence notice.
        let revoked: Vec<_> = self
            .peers
            .iter()
            .filter_map(|(&id, peer)| {
                ((all && (peer.access != Access::Unknown || peer.setup.is_some()))
                    || peer.access != Access::from(self.members.as_ref(), peer.signer))
                .then_some(id)
            })
            .collect();
        let ended = take_routes(&mut self.routes, |route| {
            all || self.members.as_ref().is_some_and(|members| {
                !members
                    .head()
                    .machines()
                    .iter()
                    .any(|member| member.id == route.machine)
            })
        });
        // A revoked peer sees the connection close. The remaining peers can
        // still receive notices about their own commands.
        let live = ended
            .into_iter()
            .filter(|(device, _)| !revoked.contains(device))
            .collect();
        let mut offline = Vec::new();
        for id in revoked {
            if let Some(peer) = self.peers.get_mut(&id)
                && let Access::Machine(machine) = &peer.access
                && peer.confirmed.take().is_some()
            {
                offline.push(machine.clone());
            }
            self.cut(id);
        }
        self.report_ended_routes(live);
        if !self.restoring {
            for machine in offline {
                self.machine_news(&machine, false);
            }
        }
    }

    fn expire_routes(&mut self) {
        let now = Instant::now();
        let ended = take_routes(&mut self.routes, |route| now >= route.until);
        self.report_ended_routes(ended);
    }

    fn report_ended_routes(&mut self, ended: Vec<(u64, [u8; 16])>) {
        for (device, token) in ended {
            self.send(device, Frame::new(Kind::ForwardAnswer, token.to_vec()));
        }
    }

    // Pairing uses false to move on to another peer. Close the connection
    // if this frame could not be queued.
    fn send(&mut self, id: u64, frame: Frame) -> bool {
        self.enqueue(id, frame, false, false)
    }

    fn enqueue(&mut self, id: u64, frame: Frame, bulk: bool, retryable_reply: bool) -> bool {
        let Some(peer) = self.peers.get(&id) else {
            return false;
        };
        match peer.out.send(frame, bulk) {
            Ok(()) => true,
            Err(SendError::SharedFull) if retryable_reply => {
                self.send(id, Frame::problem(Problem::Busy))
            }
            Err(_) => {
                self.cut_slow_reader(id);
                false
            }
        }
    }

    fn cut_slow_reader(&mut self, id: u64) {
        if self.peers[&id].access.known() {
            crate::log(format_args!("Peer could not receive messages in time."));
            self.cut(id);
        } else {
            self.displace(id);
        }
    }

    fn broadcast(&mut self, frame: Frame, allow: impl Fn(&Access) -> bool) {
        let mut full = Vec::new();
        for (&id, peer) in &self.peers {
            if allow(&peer.access) && peer.out.mark(frame.clone()).is_err() {
                full.push(id);
            }
        }
        for id in full {
            self.cut(id);
        }
    }

    pub fn maintain(&mut self) -> Result<bool, Problem> {
        let now = Instant::now();
        self.expire_pairs(now);
        if let Some(approval) = &self.approval
            && now >= approval.until
        {
            self.cancel_approval(approval.ticket);
        }
        let expired: Vec<_> = self
            .peers
            .iter()
            .filter(|&(&id, peer)| {
                peer.out.expired(now)
                    || (!peer.access.known() && now >= self.stranger_until(id, peer))
            })
            .map(|(&id, _)| id)
            .collect();
        for id in expired {
            self.displace(id);
        }
        if let Some(counts) = self.admission.report(now) {
            crate::log(format_args!("{counts}"));
        }
        self.expire_routes();
        self.db.clean_up()
    }

    fn stranger_until(&self, id: u64, peer: &Peer) -> Instant {
        let short = peer.since + limits::STRANGER_LIFE;
        let pair = self
            .pairs
            .values()
            .find(|pair| pair.belongs_to(peer.signer))
            .map(|pair| pair.until.min(short + limits::PAIR_LIFE));
        let approval = self.approval_holds(id, Instant::now());
        pair.into_iter().chain(approval).fold(short, Instant::max)
    }

    fn head(&self) -> Option<[u8; 32]> {
        self.members
            .as_ref()
            .map(|state| state.head().name().to_bytes())
    }

    fn head_news(&self) -> Frame {
        let mut body = Vec::new();
        if let Some(state) = &self.members {
            body.extend_from_slice(&state.head().number().to_be_bytes());
            body.extend_from_slice(&state.head().name().to_bytes());
        }
        Frame::new(Kind::MembersChanged, body)
    }

    fn members_news(&mut self) {
        self.broadcast(self.head_news(), |role| role.known());
    }

    fn machine_news(&mut self, machine: &Id, online: bool) {
        self.broadcast(machine_presence(machine, online), |role| {
            matches!(role, Access::Device(_))
        });
    }

    fn copy_news(&mut self, machine: &Id, session: &Id) {
        let body = [machine.as_str().as_bytes(), session.as_str().as_bytes()].concat();
        self.broadcast(Frame::new(Kind::CopyChanged, body), |role| {
            matches!(role, Access::Device(_))
        });
    }

    pub fn read_state(&self, id: u64) -> Option<State> {
        let peer = self.peers.get(&id)?;
        let setup = self.has_setup(peer);
        if let Some((_, access @ (Access::Words | Access::LetIn))) = &peer.setup
            && (!setup || *access != Access::with_recovery(self.members.as_ref(), peer.signer))
        {
            return None;
        }
        Some(match peer.access {
            Access::Device(_) | Access::Machine(_) if !self.restoring && !peer.checking_address => {
                State::Member
            }
            _ if setup => State::Setup,
            _ => State::Small,
        })
    }

    fn has_setup(&self, peer: &Peer) -> bool {
        self.approval.as_ref().is_some_and(|approval| {
            peer.setup
                .as_ref()
                .is_some_and(|(ticket, _)| *ticket == approval.ticket)
                && !approval.declined.contains(&peer.signer)
                && !approval.show.is_closed()
                && Instant::now() < approval.until
        })
    }

    pub fn status(&self) -> String {
        let mut status = if self.restoring {
            "Closed for restore.\n".into()
        } else if let Some(state) = &self.members {
            format!(
                "Ready. Link {}. {} devices, {} machines.\n",
                state.head().number(),
                state.head().devices().len(),
                state.head().machines().len()
            )
        } else {
            "Empty. Waiting for the first start.\n".into()
        };
        use std::fmt::Write as _;
        let _ = writeln!(status, "{}", self.admission.counts);
        let _ = writeln!(status, "Refused start proofs: {}.", self.refused_starts);
        status
    }

    pub fn open_approval(&mut self, mode: StartMode) -> Result<ApprovalMessages, &'static str> {
        if self.approval.is_some() {
            return Err("Another terminal is already waiting.\n");
        }
        if (mode == StartMode::First) != self.members.is_none() {
            return Err(
                "Use first-start on an empty server and new-start or restore on an existing server.\n",
            );
        }
        if mode == StartMode::Restore {
            self.db
                .close_for_restore()
                .map_err(|_| "The server could not save restore mode.\n")?;
            self.restoring = true;
            self.pairs.clear();
            self.fence(true);
            crate::log(format_args!("Server closed for restore."));
        }
        let ticket = self.next();
        let code = StartCode::random();
        let (show, receive) = mpsc::channel(1);
        let (turned_away, notices) = watch::channel(());
        self.approval = Some(Approval {
            ticket,
            code,
            mode,
            show,
            proposal: None,
            staged: HashMap::new(),
            turned_away,
            declined: HashSet::new(),
            until: Instant::now() + wire::APPROVAL,
        });
        Ok((ticket, receive, notices))
    }

    pub fn start_code(&self, ticket: u64) -> Option<zeroize::Zeroizing<String>> {
        self.approval
            .as_ref()
            .filter(|approval| approval.ticket == ticket && Instant::now() < approval.until)
            .map(|approval| approval.code.to_secret_text())
    }

    pub fn cancel_approval(&mut self, ticket: u64) {
        if self
            .approval
            .as_ref()
            .is_some_and(|approval| approval.ticket == ticket)
        {
            let approval = self.approval.take().unwrap();
            if let Some(proposal) = approval.proposal {
                self.send(proposal.peer, Frame::problem(Problem::Closed));
            }
            for peer in self.peers.values_mut() {
                if matches!(&peer.setup, Some((granted, access)) if *granted == ticket
                    && !matches!(access, Access::Words | Access::LetIn))
                {
                    peer.setup = None;
                }
            }
        }
    }

    pub fn approve(&mut self, ticket: u64, consent: &[u8]) -> (&'static str, bool) {
        let Some(approval) = self
            .approval
            .as_mut()
            .filter(|approval| approval.ticket == ticket)
        else {
            return ("The approval ended.\n", false);
        };
        let Some(proposal) = approval.proposal.take() else {
            return ("The approval ended.\n", false);
        };
        if Instant::now() >= approval.until {
            self.send(proposal.peer, Frame::problem(Problem::Closed));
            return ("The approval ended.\n", false);
        }
        let positive = if approval.mode == StartMode::Restore && proposal.phone {
            b"yes phone".as_slice()
        } else {
            b"yes"
        };
        if consent != positive {
            if self.restoring && approval.mode == StartMode::New {
                self.cancel_approval(ticket);
                self.send(proposal.peer, Frame::problem(Problem::Forbidden));
                return ("Declined. The server is still closed for restore.\n", false);
            }
            approval.declined.insert(proposal.signer);
            approval.staged.remove(&proposal.signer);
            self.send(proposal.peer, Frame::problem(Problem::Forbidden));
            return ("Declined. Waiting for another device.\n", true);
        }
        if !self.peers.contains_key(&proposal.peer) {
            return ("The device disconnected.\n", false);
        }
        if let Err(problem) = self.db.save_link(&proposal.state, true, true) {
            self.send(proposal.peer, Frame::problem(problem));
            return ("The server could not save the list.\n", false);
        }
        self.approval = None;
        self.members = Some(proposal.state);
        self.pairs.clear();
        self.fence(true);
        self.restoring = false;
        self.changes.clear();
        crate::log(format_args!("Approved list saved."));
        ("Saved. The device can reconnect.\n", false)
    }

    fn show_proposal(
        &mut self,
        peer: u64,
        state: ServerState,
        kind: MemberKind,
    ) -> Result<(), Problem> {
        let signer = self.peers.get(&peer).ok_or(Problem::Closed)?.signer;
        let approval = self.approval.as_mut().ok_or(Problem::Forbidden)?;
        if let Some(proposal) = &mut approval.proposal {
            if self.peers.contains_key(&proposal.peer)
                || proposal.signer != signer
                || proposal.state.head().name() != state.head().name()
            {
                return Err(Problem::Busy);
            }
            proposal.peer = peer;
            return Ok(());
        }
        let phone = kind == MemberKind::Phone;
        let words = login::approval_words(state.head().to_bytes());
        let mut text = format!("{kind:?} asks. Compare these words: {words}.\n");
        if approval.mode == StartMode::Restore {
            for member in state.head().devices().iter().chain(state.head().machines()) {
                let words = login::approval_words(&member.device.signer.to_bytes());
                text.push_str(&format!("{:?}: {words}\n", member.kind));
            }
        }
        if approval.mode == StartMode::Restore && phone {
            text.push_str(
                "Type yes phone to accept this list from a phone, or no to wait for a computer.\n",
            );
        } else {
            text.push_str("Type yes to save this list, or no to decline.\n");
        }
        approval.show.try_send(text).map_err(|_| Problem::Closed)?;
        approval.proposal = Some(Proposal {
            peer,
            state,
            signer,
            phone,
        });
        Ok(())
    }
}

fn take_routes(
    routes: &mut HashMap<[u8; 16], Route>,
    ends: impl Fn(&Route) -> bool,
) -> Vec<(u64, [u8; 16])> {
    let mut ended = Vec::new();
    routes.retain(|token, route| {
        if ends(route) {
            ended.push((route.device, *token));
            false
        } else {
            true
        }
    });
    ended
}

fn machine_presence(machine: &Id, online: bool) -> Frame {
    let mut body = machine.as_str().as_bytes().to_vec();
    body.push(u8::from(online));
    Frame::new(Kind::MachineChanged, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_core::{
        devices::{DeviceList, Known},
        keys::{DeviceKeys, SigningKey},
        name::Name,
        recovery::RecoveryKey,
    };

    #[test]
    fn a_full_shared_queue_only_answers_busy_in_place_of_a_retryable_reply() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let (id, _) = service.accept([10, 0, 0, 1].into()).unwrap();
        let (out, mut reply) = Outbox::recorded_with_room(0);
        service
            .attach(id, SigningKey::random().signer(), out)
            .unwrap();
        let page = Frame::new(Kind::Data, vec![0; limits::UNGUARDED_OUTGOING_BYTES]);
        assert!(service.enqueue(id, page.clone(), true, true));
        assert_eq!(reply(), Some(Frame::problem(Problem::Busy)));
        assert!(service.peers.contains_key(&id));

        assert!(!service.send(id, page));
        assert!(!service.peers.contains_key(&id));
        assert_eq!(reply(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn maintenance_closes_a_peer_whose_queued_frame_never_started() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let (id, _) = service.accept([10, 0, 0, 1].into()).unwrap();
        let (out, _reply) = Outbox::recorded();
        service
            .attach(id, SigningKey::random().signer(), out)
            .unwrap();
        let page = Frame::new(Kind::Data, vec![0; limits::UNGUARDED_OUTGOING_BYTES]);
        assert!(service.send(id, page));
        tokio::time::advance(limits::OUTGOING_WAIT).await;
        service.maintain().unwrap();
        assert!(!service.peers.contains_key(&id));
    }

    #[tokio::test(start_paused = true)]
    async fn a_word_key_is_a_stranger_even_after_verification() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let keys = DeviceKeys::random();
        let words = RecoveryKey::random();
        let owner = Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Computer,
            name: Name::new("Owner").unwrap(),
        };
        let change = DeviceList::start(&owner, &keys.signing, &words).unwrap();
        service.members = Some(ServerState::start(&change.to_bytes()).unwrap());
        let (proof, kept) = service.accept([127, 0, 0, 2].into()).unwrap();
        let signer = words.public().signer;
        let (out, _reply) = Outbox::recorded();
        assert_eq!(service.attach(proof, signer, out).unwrap(), Access::Unknown);

        for host in 3..=5 {
            assert!(service.accept([127, 0, 0, host].into()).is_some());
        }
        assert!(service.accept([127, 0, 0, 6].into()).is_none());
        tokio::time::advance(limits::LOGIN_GRACE).await;
        for host in 7..=10 {
            assert!(service.accept([127, 0, 0, host].into()).is_some());
        }
        assert!(kept.has_changed().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_tentative_pool_replaces_a_peer_from_the_busiest_address() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let sparse = service.accept([10, 0, 0, 1].into()).unwrap().1;
        let mut crowded = Vec::new();
        for _ in 0..limits::UNKNOWN_PER_ADDRESS {
            crowded.push(service.accept([10, 0, 0, 2].into()).unwrap().1);
        }
        for last in 3..=13 {
            assert!(service.accept([10, 0, 0, last].into()).is_some());
        }
        assert_eq!(service.sockets.len(), limits::UNKNOWN);
        tokio::time::advance(limits::LOGIN_GRACE).await;
        service.accept([10, 0, 0, 20].into()).unwrap();
        assert!(sparse.has_changed().is_ok());
        assert!(crowded[0].has_changed().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn known_connections_do_not_make_their_own_address_the_busiest() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let home = [10, 0, 0, 1].into();
        for _ in 0..limits::UNKNOWN_PER_ADDRESS + 1 {
            let (peer, _) = service.accept(home).unwrap();
            service.sockets.get_mut(&peer).unwrap().pool = Pool::Known;
        }
        let real = service.accept(home).unwrap().1;
        let mut silent = Vec::new();
        for number in 0..limits::UNKNOWN {
            let last = 2 + (number / limits::UNKNOWN_PER_ADDRESS) as u8;
            tokio::time::advance(limits::LOGIN_GRACE).await;
            silent.push(service.accept([10, 0, 0, last].into()).unwrap().1);
        }
        assert!(real.has_changed().is_ok());
        assert!(silent.iter().any(|socket| socket.has_changed().is_err()));
    }

    #[test]
    fn loopback_addresses_take_one_place_among_the_strangers() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        for host in 1..=16 {
            let (peer, _socket) = service.accept([127, 1, 0, host].into()).unwrap();
            service.proof_delay(peer, None);
            service.disconnect(peer);
        }
        assert_eq!(service.admission.address_count(), 1);
        let (peer, _socket) = service.accept([10, 0, 0, 9].into()).unwrap();
        let signer = essorun_core::keys::SigningKey::random().signer();
        assert_eq!(
            service.proof_delay(peer, Some(signer)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn only_a_route_whose_ten_minutes_are_up_is_reported_as_ended() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let signer = essorun_core::keys::SigningKey::random().signer();
        let (device, _socket) = service.accept([127, 0, 0, 1].into()).unwrap();
        let (out, mut reply) = Outbox::recorded();
        service.attach(device, signer, out).unwrap();
        let machine = Id::random();
        let now = Instant::now();
        for (token, until) in [(1, now), (2, now + wire::ROUTE_LIFE)] {
            service.routes.insert(
                [token; 16],
                Route {
                    device,
                    signer,
                    machine: machine.clone(),
                    until,
                },
            );
        }
        service.maintain().unwrap();
        assert_eq!(reply(), Some(Frame::new(Kind::ForwardAnswer, vec![1; 16])));
        assert!(reply().is_none());
        assert!(service.routes.contains_key(&[2; 16]));
    }

    #[test]
    fn a_recovery_page_requires_a_new_start_that_is_still_waiting() {
        let area = tempfile::tempdir().unwrap();
        let mut db = Db::open(area.path()).unwrap();
        let keys = DeviceKeys::random();
        let words = RecoveryKey::random();
        let owner = Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Computer,
            name: Name::new("Owner").unwrap(),
        };
        let change = DeviceList::start(&owner, &keys.signing, &words).unwrap();
        let state = ServerState::start(&change.to_bytes()).unwrap();
        db.save_members(&state, false, false).unwrap();
        db.close_for_restore().unwrap();
        let mut service = Service::load(db).unwrap();
        let (peer, _socket) = service.accept([127, 0, 0, 1].into()).unwrap();
        let (out, mut reply) = Outbox::recorded();
        assert_eq!(
            service.attach(peer, words.public().signer, out).unwrap(),
            Access::Unknown
        );
        assert!(service.open_approval(StartMode::First).is_err());
        let (ticket, _prompts, _notices) = service.open_approval(StartMode::New).unwrap();
        let page = |offset: u64| Frame::new(Kind::WordsState, offset.to_be_bytes().into());
        start_tests::prove_current(&mut service, peer);
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        assert!(service.handle(peer, page(0)));
        assert_eq!(reply().unwrap().kind, Kind::Data);
        service.cancel_approval(ticket);
        assert!(!service.handle(peer, page(1)));

        let (peer, _socket) = service.accept([127, 0, 0, 1].into()).unwrap();
        let (out, mut reply) = Outbox::recorded();
        service.attach(peer, words.public().signer, out).unwrap();
        let (_ticket, _prompts, _notices) = service.open_approval(StartMode::New).unwrap();
        start_tests::prove_current(&mut service, peer);
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        assert!(service.handle(peer, page(0)));
        assert_eq!(reply().unwrap().kind, Kind::Data);
        service.approval.as_mut().unwrap().until = Instant::now();
        assert!(!service.handle(peer, page(1)));
    }

    #[test]
    fn a_proposal_that_just_expired_still_gets_an_answer() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let keys = DeviceKeys::random();
        let words = RecoveryKey::random();
        let owner = Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Computer,
            name: Name::new("Owner").unwrap(),
        };
        let change = DeviceList::start(&owner, &keys.signing, &words).unwrap();
        let state = ServerState::start(&change.to_bytes()).unwrap();
        let (peer, _socket) = service.accept([127, 0, 0, 1].into()).unwrap();
        let (out, mut reply) = Outbox::recorded();
        service.attach(peer, keys.signing.signer(), out).unwrap();
        let (ticket, _prompts, _notices) = service.open_approval(StartMode::First).unwrap();
        service
            .show_proposal(peer, state, MemberKind::Computer)
            .unwrap();
        service.approval.as_mut().unwrap().until = Instant::now();
        assert!(!service.approve(ticket, b"yes").1);
        assert_eq!(reply(), Some(Frame::problem(Problem::Closed)));
        assert!(service.members.is_none());
    }
}

#[cfg(test)]
mod limit_tests;
#[cfg(test)]
mod start_tests;
