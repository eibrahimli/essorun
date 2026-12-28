//! Owns the live roles and transitions. No socket operation waits in this lock.

mod requests;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    net::IpAddr,
    time::{Duration, Instant},
};

use essorun_connection::{Frame, Kind, Problem, Role, State, limits as wire, login};
use essorun_core::{
    devices::Kind as MemberKind,
    id::Id,
    keys::Signer,
    members::{Role as CoreRole, ServerState},
};
use tokio::sync::{mpsc, watch};

use crate::{db::Db, limits, peers::Outbox};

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

    fn from(state: Option<&ServerState>, signer: Signer) -> Self {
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

struct Peer {
    signer: Signer,
    access: Access,
    out: Outbox,
    setup: Option<u64>,
    confirmed: Option<[u8; 32]>,
}

struct Socket {
    address: IpAddr,
    known: bool,
    _close: watch::Sender<()>,
}

impl Socket {
    fn group(&self) -> IpAddr {
        address_group(self.address)
    }
}

fn address_group(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(ip) if ip.is_loopback() => IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        _ => address,
    }
}

struct Attempts {
    at: Instant,
    count: u8,
}

struct Pair {
    owner: Signer,
    device: Option<Signer>,
    until: Instant,
    offer: Vec<u8>,
    welcome: Option<Vec<u8>>,
    address: IpAddr,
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
    mode: StartMode,
    show: mpsc::Sender<String>,
    proposal: Option<Proposal>,
    staged: HashMap<Signer, Stage>,
    turned_away: watch::Sender<()>,
    declined: HashSet<Signer>,
    until: Instant,
}

pub(crate) struct Service {
    db: Db,
    members: Option<ServerState>,
    restoring: bool,
    serial: u64,
    sockets: HashMap<u64, Socket>,
    peers: HashMap<u64, Peer>,
    strangers: HashMap<IpAddr, Attempts>,
    word_try: Option<Instant>,
    let_in_try: Option<Instant>,
    pairs: HashMap<Id, Pair>,
    routes: HashMap<[u8; 16], Route>,
    changes: VecDeque<(Instant, Signer)>,
    approval: Option<Approval>,
}

impl Service {
    pub fn load(db: Db) -> io::Result<Self> {
        let (members, restoring) = db.load()?;
        Ok(Self {
            db,
            members,
            restoring,
            serial: 0,
            sockets: HashMap::new(),
            peers: HashMap::new(),
            strangers: HashMap::new(),
            word_try: None,
            let_in_try: None,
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

    pub fn accept(&mut self, address: IpAddr) -> Option<(u64, watch::Receiver<()>)> {
        let group = address_group(address);
        let comparing = self
            .approval
            .as_ref()
            .and_then(|approval| approval.proposal.as_ref())
            .map(|proposal| proposal.peer);
        let tentative = |id, socket: &Socket| !socket.known && comparing != Some(id);
        let mut same = 0;
        let mut unknown = 0;
        // A known device never makes its own address look busy.
        let mut strangers = HashMap::<_, usize>::new();
        for (&id, socket) in &self.sockets {
            same += usize::from(socket.group() == group);
            if tentative(id, socket) {
                unknown += 1;
                *strangers.entry(socket.group()).or_default() += 1;
            }
        }
        let address_full = same >= limits::PER_ADDRESS
            || strangers.get(&group).copied().unwrap_or(0) >= limits::UNKNOWN_PER_ADDRESS;
        if address_full || self.sockets.len() >= limits::CONNECTIONS || unknown >= limits::UNKNOWN {
            let old = self
                .sockets
                .iter()
                .filter(|(id, socket)| {
                    tentative(**id, socket) && (!address_full || socket.group() == group)
                })
                .min_by_key(|(id, socket)| {
                    (
                        std::cmp::Reverse(strangers[&socket.group()]),
                        self.peers.contains_key(id),
                        **id,
                    )
                })
                .map(|(&id, _)| id)?;
            self.disconnect(old);
        }
        let peer = self.next();
        let (close, receiver) = watch::channel(());
        self.sockets.insert(
            peer,
            Socket {
                address,
                known: false,
                _close: close,
            },
        );
        Some((peer, receiver))
    }

    pub fn proof_delay(&mut self, peer: u64, signer: Option<Signer>) -> Option<Duration> {
        let socket = self.sockets.get_mut(&peer)?;
        let address = socket.group();
        let access = signer.map_or(Access::Unknown, |signer| {
            Access::from(self.members.as_ref(), signer)
        });
        socket.known = access != Access::Unknown;
        match access {
            Access::Words => {
                let now = Instant::now();
                if self
                    .word_try
                    .is_some_and(|last| now.duration_since(last) < limits::WORDS_WINDOW)
                {
                    return None;
                }
                self.word_try = Some(now);
                Some(limits::WORDS_PAUSE)
            }
            Access::Unknown => {
                let now = Instant::now();
                self.strangers
                    .retain(|_, hit| now.duration_since(hit.at) < limits::STRANGER_WINDOW);
                if self.strangers.len() >= limits::ADDRESSES
                    && !self.strangers.contains_key(&address)
                {
                    return None;
                }
                let hit = self
                    .strangers
                    .entry(address)
                    .or_insert(Attempts { at: now, count: 0 });
                if hit.count >= limits::STRANGER_TRIES {
                    return None;
                }
                let pause = limits::STRANGER_PAUSE * u32::from(hit.count);
                hit.count += 1;
                Some(pause)
            }
            _ => Some(Duration::ZERO),
        }
    }

    pub fn attach(&mut self, id: u64, signer: Signer, out: Outbox) -> Result<Access, Problem> {
        let socket = self.sockets.get_mut(&id).ok_or(Problem::Closed)?;
        let access = Access::from(self.members.as_ref(), signer);
        socket.known = access != Access::Unknown;
        if let Access::Machine(machine) = &access
            && !self.restoring
        {
            let first = self.db.inventory(machine, "", false)?;
            out.send(Frame::new(Kind::InventoryPage, first), true)?;
            let old = self
                .peers
                .iter()
                .find(|(_, peer)| peer.access == access)
                .map(|(&id, _)| id);
            if let Some(old) = old {
                self.cut(old);
            }
        }
        self.peers.insert(
            id,
            Peer {
                signer,
                access: access.clone(),
                out,
                setup: None,
                confirmed: None,
            },
        );
        if matches!(
            access,
            Access::Device(_) | Access::Machine(_) | Access::LetIn
        ) && !self.restoring
        {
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
        crate::log(format_args!("Peer connected as {:?}.", access.role()));
        Ok(access)
    }

    pub fn disconnect(&mut self, id: u64) {
        self.sockets.remove(&id);
        self.cut(id);
    }

    fn cut(&mut self, id: u64) {
        let Some(peer) = self.peers.remove(&id) else {
            return;
        };
        self.routes.retain(|_, route| route.device != id);
        if let Some(approval) = self.approval.as_mut()
            && approval
                .staged
                .get(&peer.signer)
                .is_some_and(|stage| stage.peer == id)
        {
            approval.staged.remove(&peer.signer);
        }
        if let Access::Machine(machine) = peer.access
            && peer.confirmed.is_some()
            && !self.restoring
        {
            self.machine_news(&machine, false);
        }
        crate::log(format_args!("Peer disconnected."));
    }

    fn fence(&mut self, all: bool) {
        // Remove every changed peer before enqueuing even a presence notice.
        let revoked: Vec<_> = self
            .peers
            .iter()
            .filter_map(|(&id, peer)| {
                (all || peer.access != Access::from(self.members.as_ref(), peer.signer))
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
        let mut last = HashMap::<_, Vec<_>>::new();
        let mut live = Vec::new();
        for (device, token) in ended {
            if revoked.contains(&device) {
                last.entry(device).or_default().push(token);
            } else {
                live.push((device, token));
            }
        }
        let mut offline = Vec::new();
        for id in revoked {
            if let Some(tokens) = last.remove(&id) {
                self.peers[&id].out.finish_routes(tokens);
            }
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

    fn send(&mut self, id: u64, frame: Frame) -> bool {
        self.enqueue(id, frame, false)
    }

    fn enqueue(&mut self, id: u64, frame: Frame, bulk: bool) -> bool {
        let Some(peer) = self.peers.get(&id) else {
            return false;
        };
        if peer.out.send(frame, bulk).is_ok() {
            return true;
        }
        crate::log(format_args!("Peer could not receive messages in time."));
        self.cut(id);
        false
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
        self.expire_routes();
        self.db.clean_up()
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
        self.broadcast(self.head_news(), |role| {
            matches!(role, Access::Device(_) | Access::Machine(_) | Access::LetIn)
        });
    }

    fn machine_news(&mut self, machine: &Id, online: bool) {
        self.broadcast(machine_presence(machine, online), |role| {
            matches!(role, Access::Device(_))
        });
    }

    fn copy_news(&mut self, machine: &Id, session: &Id) {
        let body = [machine.as_str().as_bytes(), session.as_str().as_bytes()].concat();
        self.broadcast(Frame::new(Kind::CopyChanged, body), |role| {
            matches!(role, Access::Device(_) | Access::LetIn)
        });
    }

    pub fn read_state(&self, id: u64) -> Option<State> {
        let peer = self.peers.get(&id)?;
        Some(match peer.access {
            Access::Device(_) | Access::Machine(_) if !self.restoring => State::Member,
            _ if self.has_setup(peer) => State::Setup,
            _ => State::Small,
        })
    }

    fn has_setup(&self, peer: &Peer) -> bool {
        self.approval.as_ref().is_some_and(|approval| {
            peer.setup == Some(approval.ticket)
                && !approval.declined.contains(&peer.signer)
                && Instant::now() < approval.until
        })
    }

    pub fn status(&self) -> String {
        if self.restoring {
            return "Closed for restore.\n".into();
        }
        let Some(state) = &self.members else {
            return "Empty. Waiting for the first start.\n".into();
        };
        format!(
            "Ready. Link {}. {} devices, {} machines.\n",
            state.head().number(),
            state.head().devices().len(),
            state.head().machines().len()
        )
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
            self.fence(true);
            crate::log(format_args!("Server closed for restore."));
        }
        let ticket = self.next();
        let (show, receive) = mpsc::channel(1);
        let (turned_away, notices) = watch::channel(());
        self.approval = Some(Approval {
            ticket,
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
                self.approval = None;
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
        if let Err(problem) = self.db.save_members(&proposal.state, true, true) {
            self.send(proposal.peer, Frame::problem(problem));
            return ("The server could not save the list.\n", false);
        }
        self.approval = None;
        self.members = Some(proposal.state);
        self.fence(true);
        self.restoring = false;
        self.pairs.clear();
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
        if approval.proposal.is_some() {
            return Err(Problem::Busy);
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
        keys::DeviceKeys,
        name::Name,
        recovery::RecoveryKey,
    };

    #[test]
    fn loopback_shares_a_tentative_limit_and_a_verified_word_key_keeps_its_place() {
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
        assert_eq!(
            service.proof_delay(proof, Some(words.public().signer)),
            Some(limits::WORDS_PAUSE)
        );

        let mut pending = Vec::new();
        for host in 3..=12 {
            pending.push(service.accept([127, 0, 0, host].into()).unwrap().1);
        }
        assert!(kept.has_changed().is_ok());
        assert_eq!(
            pending
                .iter()
                .filter(|socket| socket.has_changed().is_ok())
                .count(),
            limits::UNKNOWN_PER_ADDRESS
        );
    }

    #[test]
    fn a_full_tentative_pool_replaces_a_peer_from_the_busiest_address() {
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
        service.accept([10, 0, 0, 20].into()).unwrap();
        assert!(sparse.has_changed().is_ok());
        assert!(crowded[0].has_changed().is_err());
    }

    #[test]
    fn known_connections_do_not_make_their_own_address_the_busiest() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let home = [10, 0, 0, 1].into();
        for _ in 0..limits::UNKNOWN_PER_ADDRESS + 1 {
            let (peer, _) = service.accept(home).unwrap();
            service.sockets.get_mut(&peer).unwrap().known = true;
        }
        let real = service.accept(home).unwrap().1;
        let mut silent = Vec::new();
        for number in 0..limits::UNKNOWN {
            let last = 2 + (number / limits::UNKNOWN_PER_ADDRESS) as u8;
            silent.push(service.accept([10, 0, 0, last].into()).unwrap().1);
        }
        assert!(real.has_changed().is_ok());
        assert!(silent.iter().any(|socket| socket.has_changed().is_err()));
    }

    #[test]
    fn loopback_addresses_take_one_place_among_the_strangers() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        for number in 0..limits::ADDRESSES as u32 {
            let [_, _, high, low] = number.to_be_bytes();
            let (peer, _socket) = service.accept([127, 1, high, low].into()).unwrap();
            service.proof_delay(peer, None);
            service.disconnect(peer);
        }
        let (peer, _socket) = service.accept([10, 0, 0, 9].into()).unwrap();
        let signer = essorun_core::keys::SigningKey::random().signer();
        assert_eq!(
            service.proof_delay(peer, Some(signer)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn each_address_has_a_share_of_the_places_for_pairing() {
        let area = tempfile::tempdir().unwrap();
        let mut service = Service::load(Db::open(area.path()).unwrap()).unwrap();
        let mut offer = |last: usize| {
            let signer = essorun_core::keys::SigningKey::random().signer();
            let body = [Id::random().as_str().as_bytes(), &[1; 42]].concat();
            service.offer(signer, [10, 0, 0, last as u8].into(), body)
        };
        for _ in 0..limits::PAIRS_PER_ADDRESS {
            assert_eq!(offer(1), Ok(()));
        }
        assert_eq!(offer(1), Err(Problem::Busy));
        for number in limits::PAIRS_PER_ADDRESS..limits::PAIRS {
            assert_eq!(offer(1 + number / limits::PAIRS_PER_ADDRESS), Ok(()));
        }
        assert_eq!(offer(100), Err(Problem::Busy));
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
            Access::Words
        );
        assert!(service.open_approval(StartMode::First).is_err());
        let (ticket, _prompts, _notices) = service.open_approval(StartMode::New).unwrap();
        let signer = words.public().signer;
        assert_eq!(
            service.proof_delay(peer, Some(signer)),
            Some(limits::WORDS_PAUSE)
        );
        let (another, _socket) = service.accept([127, 0, 0, 1].into()).unwrap();
        assert_eq!(service.proof_delay(another, Some(signer)), None);
        let page = |offset: u64| Frame::new(Kind::WordsState, offset.to_be_bytes().into());
        assert!(service.handle(peer, page(0)));
        assert_eq!(reply().unwrap().kind, Kind::Data);
        service.cancel_approval(ticket);
        assert!(service.handle(peer, page(1)));
        assert_eq!(reply(), Some(Frame::problem(Problem::Closed)));

        let (_ticket, _prompts, _notices) = service.open_approval(StartMode::New).unwrap();
        assert!(service.handle(peer, page(0)));
        assert_eq!(reply().unwrap().kind, Kind::Data);
        service.approval.as_mut().unwrap().until = Instant::now();
        assert!(service.handle(peer, page(1)));
        assert_eq!(reply(), Some(Frame::problem(Problem::Closed)));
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
