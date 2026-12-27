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

struct Approval {
    ticket: u64,
    mode: StartMode,
    show: mpsc::Sender<String>,
    proposal: Option<Proposal>,
    staged: HashMap<u64, (ServerState, usize)>,
    declined: HashSet<Signer>,
    until: Instant,
}

pub(crate) struct Service {
    db: Db,
    members: Option<ServerState>,
    restoring: bool,
    serial: u64,
    sockets: HashMap<u64, (IpAddr, watch::Sender<()>)>,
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
        let tentative = |id| {
            self.peers
                .get(id)
                .is_none_or(|peer| peer.access == Access::Unknown)
        };
        let same = self
            .sockets
            .values()
            .filter(|(ip, _)| *ip == address)
            .count();
        let same_unknown = self
            .sockets
            .iter()
            .filter(|(id, (ip, _))| *ip == address && tentative(id))
            .count();
        let unknown = self.sockets.keys().filter(|id| tentative(id)).count();
        let address_full =
            same >= limits::PER_ADDRESS || same_unknown >= limits::UNKNOWN_PER_ADDRESS;
        if address_full || self.sockets.len() >= limits::CONNECTIONS || unknown >= limits::UNKNOWN {
            // A new connection has not had a chance to prove it is known yet.
            // Replace an older tentative socket while preserving known peers.
            let old = self
                .sockets
                .iter()
                .filter(|(id, (ip, _))| tentative(id) && (!address_full || *ip == address))
                .map(|(&id, _)| id)
                .min_by_key(|id| (self.peers.contains_key(id), *id))?;
            self.disconnect(old);
        }
        let peer = self.next();
        let (close, receiver) = watch::channel(());
        self.sockets.insert(peer, (address, close));
        Some((peer, receiver))
    }

    pub fn proof_delay(&mut self, signer: Option<Signer>, address: IpAddr) -> Option<Duration> {
        match signer.map_or(Access::Unknown, |signer| {
            Access::from(self.members.as_ref(), signer)
        }) {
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
        if !self.sockets.contains_key(&id) {
            return Err(Problem::Closed);
        }
        let access = Access::from(self.members.as_ref(), signer);
        if let Access::Machine(machine) = &access
            && !self.restoring
        {
            let first = self.db.inventory(machine, "")?;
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
            self.peers[&id].out.mark(self.head_news());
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
        self.routes
            .retain(|_, route| route.device != id && Instant::now() < route.until);
        if let Some(approval) = self.approval.as_mut() {
            approval.staged.remove(&id);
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
        if all {
            self.routes.clear();
        } else if let Some(members) = &self.members {
            self.routes.retain(|_, route| {
                members
                    .head()
                    .machines()
                    .iter()
                    .any(|member| member.id == route.machine)
            });
        }
        // Remove every changed peer before enqueuing even a presence notice.
        let revoked: Vec<_> = self
            .peers
            .iter()
            .filter_map(|(&id, peer)| {
                (all || peer.access != Access::from(self.members.as_ref(), peer.signer))
                    .then_some(id)
            })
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
        if !self.restoring {
            for machine in offline {
                self.machine_news(&machine, false);
            }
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
        for peer in self.peers.values() {
            if allow(&peer.access) {
                peer.out.mark(frame.clone());
            }
        }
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

    pub fn open_approval(
        &mut self,
        mode: StartMode,
    ) -> Result<(u64, mpsc::Receiver<String>), &'static str> {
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
        self.approval = Some(Approval {
            ticket,
            mode,
            show,
            proposal: None,
            staged: HashMap::new(),
            declined: HashSet::new(),
            until: Instant::now() + wire::APPROVAL,
        });
        Ok((ticket, receive))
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
        let positive = if approval.mode == StartMode::Restore && proposal.phone {
            b"yes phone".as_slice()
        } else {
            b"yes"
        };
        if consent != positive {
            approval.declined.insert(proposal.signer);
            let signer = proposal.signer;
            approval
                .staged
                .retain(|id, _| self.peers.get(id).is_some_and(|p| p.signer != signer));
            self.send(proposal.peer, Frame::problem(Problem::Forbidden));
            return ("Declined. Waiting for another device.\n", true);
        }
        if Instant::now() >= approval.until || !self.peers.contains_key(&proposal.peer) {
            return ("The device disconnected or the approval ended.\n", false);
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

fn machine_presence(machine: &Id, online: bool) -> Frame {
    let mut body = machine.as_str().as_bytes().to_vec();
    body.push(u8::from(online));
    Frame::new(Kind::MachineChanged, body)
}
