use essorun_connection::{Fields, put_part};
use essorun_core::{
    Refused, devices::Agreement, entry::SealedEntry, envelope::SessionEnvelope, members::Change,
};

use super::*;

impl Service {
    pub fn handle(&mut self, peer: u64, frame: Frame) -> bool {
        self.received(peer, Instant::now());
        let Some(connection) = self.peers.get(&peer) else {
            return false;
        };
        let signer = connection.signer;
        let access = Access::from(self.members.as_ref(), signer);
        if connection.access != access {
            self.cut(peer);
            return false;
        }
        if connection.checking_address
            && !matches!(frame.kind, Kind::Links | Kind::Ping | Kind::Pong)
        {
            return self.send(peer, Frame::problem(Problem::Forbidden));
        }
        let setup = self.has_setup(connection);
        let bulk = matches!(
            frame.kind,
            Kind::Inventory
                | Kind::Envelopes
                | Kind::Entries
                | Kind::SessionState
                | Kind::WordsState
        );
        match self.request(peer, signer, &access, setup, frame) {
            Ok(Some(reply)) => self.enqueue(peer, reply, bulk),
            Ok(None) => self.peers.contains_key(&peer),
            Err(problem) => {
                if matches!(problem, Problem::DiskFull | Problem::Storage) {
                    crate::log(format_args!("{}", problem.text()));
                }
                self.send(peer, Frame::problem(problem))
            }
        }
    }

    fn request(
        &mut self,
        peer: u64,
        signer: Signer,
        access: &Access,
        setup: bool,
        frame: Frame,
    ) -> Result<Option<Frame>, Problem> {
        use Kind::{
            Answer, Begin, BeginStart, CatchUp, Change, Command, Confirm, Confirmations, Delete,
            Entries, Entry, EntryBatch, Envelope, Envelopes, Forget, Inventory, LetIn, Links,
            Offer, PairWelcome, Ping, Pong, Presence, RestoreChange, SessionState, Start,
            TakeOffer, TakeWelcome, WordsState,
        };
        let result = if frame.kind == Ping {
            self.peers
                .get(&peer)
                .unwrap()
                .out
                .mark(Frame::empty(Pong))?;
            None
        } else if frame.kind == Pong {
            None
        } else if matches!(frame.kind, Begin | BeginStart) {
            if matches!(access, Access::Machine(_) | Access::Words) {
                return Err(Problem::Forbidden);
            }
            let mode = match (frame.kind, frame.body.as_slice()) {
                (Begin, []) => None,
                (BeginStart, [0]) => Some(StartMode::First),
                (BeginStart, [1]) => Some(StartMode::New),
                _ => return Err(Problem::Invalid),
            };
            let approval = self
                .approval
                .as_ref()
                .filter(|a| {
                    Instant::now() < a.until
                        && !a.declined.contains(&signer)
                        && mode.is_none_or(|mode| a.mode == mode)
                })
                .ok_or(Problem::Forbidden)?;
            self.peers.get_mut(&peer).unwrap().setup = Some(approval.ticket);
            Some(done())
        } else if setup && matches!(frame.kind, Start | CatchUp | RestoreChange) {
            return self.setup_request(peer, signer, frame);
        } else if self.restoring {
            if matches!(access, Access::Words)
                && frame.kind == WordsState
                && self.approval.as_ref().is_some_and(|approval| {
                    approval.mode == StartMode::New
                        && Instant::now() < approval.until
                        && !approval.show.is_closed()
                })
            {
                Some(data(self.db.words_page(number(&frame.body)?)?))
            } else if setup && frame.kind == Links {
                if matches!(access, Access::Device(_)) {
                    Some(data(self.links(signer, &frame.body, true)?))
                } else {
                    number(&frame.body)?;
                    Some(data(self.head_news().body))
                }
            } else {
                return Err(Problem::Closed);
            }
        } else {
            if matches!(frame.kind, Change | LetIn)
                && self
                    .approval
                    .as_ref()
                    .is_some_and(|approval| approval.proposal.is_some())
            {
                return Err(Problem::Busy);
            }
            match (access, frame.kind) {
                (
                    Access::Device(_) | Access::Machine(_) | Access::LetIn | Access::Removed,
                    Links,
                ) => Some(data(self.links(signer, &frame.body, false)?)),
                (Access::Words, WordsState) => {
                    Some(data(self.db.words_page(number(&frame.body)?)?))
                }
                (Access::Words, LetIn) => {
                    let now = Instant::now();
                    if self
                        .let_in_try
                        .is_some_and(|last| now.duration_since(last) < limits::WORDS_WINDOW)
                    {
                        return Err(Problem::Busy);
                    }
                    self.let_in_try = Some(now);
                    let mut state = self.saved()?.clone();
                    state.let_in(&frame.body).map_err(refused)?;
                    self.db.save_members(&state, false, false)?;
                    self.members = Some(state);
                    self.fence(false);
                    self.members_news();
                    crate::log(format_args!("Recovery access recorded."));
                    Some(done())
                }
                (Access::Device(_), Change) => {
                    self.change(signer, &frame.body)?;
                    Some(done())
                }
                (Access::Device(id) | Access::Machine(id), Confirm) => {
                    self.confirm(peer, id, &frame.body)?;
                    Some(done())
                }
                (Access::Device(_) | Access::LetIn, Confirmations) => {
                    empty(&frame.body)?;
                    Some(data(self.db.confirmations()?))
                }
                (Access::Device(_), Presence) => {
                    empty(&frame.body)?;
                    let mut online = self.saved()?.head().name().to_bytes().to_vec();
                    for peer in self.peers.values() {
                        match &peer.access {
                            Access::Device(id) => online.extend_from_slice(id.as_str().as_bytes()),
                            Access::Machine(id) if peer.confirmed.is_some() => {
                                online.extend_from_slice(id.as_str().as_bytes());
                            }
                            _ => {}
                        }
                    }
                    Some(data(online))
                }
                (Access::Unknown, Offer) => {
                    self.offer(signer, self.sockets[&peer].group, frame.body)?;
                    Some(done())
                }
                (Access::Device(_), TakeOffer | PairWelcome) => Some(self.welcome(signer, frame)?),
                (Access::Unknown | Access::Device(_) | Access::Machine(_), TakeWelcome) => {
                    Some(self.take_welcome(signer, &frame.body)?)
                }
                (Access::Device(_), Command) => Some(self.command(peer, signer, frame.body)?),
                (Access::Machine(_), Answer) => {
                    self.answer(peer, frame.body)?;
                    Some(done())
                }
                (Access::Machine(id), Envelope) => {
                    let envelope = SessionEnvelope::from_bytes(&frame.body).map_err(refused)?;
                    if envelope.machine != *id || !envelope.is_from(signer) {
                        return Err(Problem::Invalid);
                    }
                    if self.db.envelope(&envelope, &frame.body)? {
                        self.copy_news(id, &envelope.session);
                    }
                    Some(done())
                }
                (Access::Machine(id), Entry) => {
                    let entry = SealedEntry::from_bytes(&frame.body).map_err(refused)?;
                    entry
                        .own_number(&signer, &entry.session, entry.kind)
                        .map_err(refused)?;
                    if self.db.entry(id, &entry, &frame.body)? {
                        self.copy_news(id, &entry.session);
                    }
                    Some(done())
                }
                (Access::Machine(id), EntryBatch) => {
                    let mut fields = Fields::new(&frame.body);
                    let mut entries = Vec::new();
                    while !fields.rest().is_empty() {
                        if entries.len() == wire::PAGE_ROWS {
                            return Err(Problem::Invalid);
                        }
                        let bytes = fields.part()?;
                        let entry = SealedEntry::from_bytes(bytes).map_err(refused)?;
                        entry
                            .own_number(&signer, &entry.session, essorun_core::entry::Kind::Entry)
                            .map_err(refused)?;
                        entries.push((entry, bytes));
                    }
                    let (first, _) = entries.first().ok_or(Problem::Invalid)?;
                    self.db.append_entries(id, &entries, frame.body.len())?;
                    self.copy_news(id, &first.session);
                    Some(done())
                }
                (Access::Machine(machine), Delete) => {
                    let session = only_id(&frame.body)?;
                    self.delete(machine, &session)?;
                    Some(done())
                }
                (Access::Device(_), Forget) => {
                    if device_kind(self.saved()?, signer)? != MemberKind::Computer {
                        return Err(Problem::Forbidden);
                    }
                    let mut fields = Fields::new(&frame.body);
                    let machine = fields.id()?;
                    let session = fields.id()?;
                    fields.end()?;
                    if self
                        .saved()?
                        .head()
                        .machines()
                        .iter()
                        .any(|member| member.id == machine)
                    {
                        return Err(Problem::Forbidden);
                    }
                    if !self.db.knows_session(&machine, &session)? {
                        return Err(Problem::Missing);
                    }
                    self.delete(&machine, &session)?;
                    Some(done())
                }
                (Access::Machine(machine), Inventory) => {
                    Some(data(self.inventory(machine, &frame.body, false)?))
                }
                (Access::Device(_) | Access::LetIn, Inventory) => {
                    let mut fields = Fields::new(&frame.body);
                    let machine = fields.id()?;
                    let mut cursor = fields.rest();
                    let with_state = matches!(cursor.len(), 1 | 17) && cursor.last() == Some(&1);
                    if with_state {
                        cursor = &cursor[..cursor.len() - 1];
                    }
                    Some(data(self.inventory(&machine, cursor, with_state)?))
                }
                (
                    Access::Device(_) | Access::LetIn | Access::Machine(_),
                    Envelopes | Entries | SessionState,
                ) => Some(data(self.copy(access, frame)?)),
                _ => return Err(Problem::Forbidden),
            }
        };
        Ok(result)
    }

    fn saved(&self) -> Result<&ServerState, Problem> {
        self.members.as_ref().ok_or(Problem::Missing)
    }

    fn links(&self, signer: Signer, body: &[u8], public: bool) -> Result<Vec<u8>, Problem> {
        let number = number(body)?;
        let saved = self.saved()?;
        let (view, more) = saved.view_page(signer, number, limits::LINK_ROWS);
        let last = link_page(&view, more, public);
        if last.len() < wire::CHANGE {
            return Ok(last);
        }
        if view.links.len() > 1 {
            let (early, more) = saved.view_page(signer, number, view.links.len() - 1);
            return Ok(link_page(&early, more, public));
        }
        // Older databases may already have a slightly larger final page.
        if last.len() < wire::DATA {
            Ok(last)
        } else {
            Err(Problem::Storage)
        }
    }

    fn setup_request(
        &mut self,
        peer: u64,
        signer: Signer,
        frame: Frame,
    ) -> Result<Option<Frame>, Problem> {
        let approval = self.approval.as_mut().ok_or(Problem::Forbidden)?;
        if approval.proposal.is_some() || approval.declined.contains(&signer) {
            return Err(Problem::Busy);
        }
        match (approval.mode, frame.kind) {
            (StartMode::First | StartMode::New, Kind::Start) => {
                let draft = Change::from_bytes(&frame.body).map_err(refused)?;
                check_final_page(&draft)?;
                let state = ServerState::start(&frame.body).map_err(refused)?;
                let kind = device_kind(&state, signer)?;
                self.show_proposal(peer, state, kind)?;
                Ok(None)
            }
            (StartMode::Restore, Kind::CatchUp) => {
                let original = self.members.as_ref().ok_or(Problem::Missing)?;
                let mut fields = Fields::new(&frame.body);
                let mut links = Vec::new();
                while !fields.rest().is_empty() {
                    if links.len() == limits::CATCH_UP_LINKS {
                        return Err(Problem::Invalid);
                    }
                    links.push(fields.part()?);
                }
                if links.is_empty() {
                    return Err(Problem::Invalid);
                }
                let current = approval.staged.get(&signer);
                if current.is_some_and(|stage| stage.peer != peer) {
                    approval.turned_away.send_replace(());
                    return Err(Problem::Busy);
                }
                let mut stage =
                    current.map_or_else(|| original.clone(), |stage| stage.state.clone());
                let head = stage.head().name();
                stage.catch_up(&links).map_err(refused)?;
                crate::db::check_history_size(&stage)?;
                if stage.head().name() != head {
                    let used = current.map_or(0, |stage| stage.used) + frame.body.len();
                    if used > limits::STAGED_BYTES {
                        approval.turned_away.send_replace(());
                        return Err(Problem::Busy);
                    }
                    if current.is_none() && approval.staged.len() >= limits::RESTORE_STAGES {
                        approval.turned_away.send_replace(());
                        let displaced = approval
                            .staged
                            .iter()
                            .filter(|(who, stage)| !computer(&stage.state, **who))
                            .min_by_key(|(_, stage)| stage.peer)
                            .map(|(&who, _)| who);
                        match displaced {
                            Some(who) if computer(&stage, signer) => {
                                approval.staged.remove(&who);
                            }
                            _ => return Err(Problem::Busy),
                        }
                    }
                    approval.staged.insert(
                        signer,
                        Stage {
                            peer,
                            state: stage,
                            used,
                        },
                    );
                }
                Ok(Some(done()))
            }
            (StartMode::Restore, Kind::RestoreChange) => {
                let staged = approval.staged.get(&signer);
                if staged.is_some_and(|stage| stage.peer != peer) {
                    approval.turned_away.send_replace(());
                    return Err(Problem::Busy);
                }
                let mut state = staged
                    .map(|stage| &stage.state)
                    .or(self.members.as_ref())
                    .ok_or(Problem::Missing)?
                    .clone();
                let draft = Change::from_bytes(&frame.body).map_err(refused)?;
                if draft.link().signer() != signer || draft.link().number() <= state.head().number()
                {
                    return Err(Problem::Forbidden);
                }
                device_kind(&state, signer)?;
                check_final_page(&draft)?;
                state.apply(&frame.body).map_err(refused)?;
                crate::db::check_history_size(&state)?;
                let kind = device_kind(&state, signer)?;
                self.show_proposal(peer, state, kind)?;
                Ok(None)
            }
            _ => Err(Problem::Forbidden),
        }
    }

    fn change(&mut self, signer: Signer, bytes: &[u8]) -> Result<(), Problem> {
        let mut state = self.saved()?.clone();
        let change = Change::from_bytes(bytes).map_err(refused)?;
        if change.link().signer() != signer {
            return Err(Problem::Forbidden);
        }
        let old = state.head().name();
        if old == change.link().name() {
            return Ok(());
        }
        let now = Instant::now();
        self.changes
            .retain(|(at, _)| now.duration_since(*at) < limits::CHANGE_WINDOW);
        let own = self
            .changes
            .iter()
            .filter(|(_, key)| *key == signer)
            .count();
        let computer = device_kind(&state, signer)? == MemberKind::Computer;
        // A phone cannot take the last place from a computer that must remove it.
        let ceiling = if computer {
            limits::CHANGES
        } else {
            limits::CHANGES - 1
        };
        let share = !computer || state.head().devices().len() > 1;
        if self.changes.len() >= ceiling || (share && own >= limits::CHANGES_PER_SIGNER) {
            return Err(Problem::Busy);
        }
        check_final_page(&change)?;
        state.apply(bytes).map_err(refused)?;
        self.db.save_link(&state, false, false)?;
        self.changes.push_back((now, signer));
        self.members = Some(state);
        self.fence(false);
        self.members_news();
        crate::log(format_args!("Membership change saved."));
        Ok(())
    }

    fn confirm(&mut self, peer: u64, id: &Id, bytes: &[u8]) -> Result<(), Problem> {
        let (member, agreement) = self.saved()?.check_confirmation(bytes).map_err(refused)?;
        if member != *id {
            return Err(Problem::Forbidden);
        }
        if agreement != Agreement::Same {
            return Err(Problem::ListChanged);
        }
        self.db.confirm(id, bytes)?;
        let head = self.head();
        let connection = self.peers.get_mut(&peer).unwrap();
        let first = connection.confirmed.is_none();
        connection.confirmed = head;
        if first && matches!(connection.access, Access::Machine(_)) {
            self.machine_news(id, true);
        }
        Ok(())
    }

    pub(super) fn offer(
        &mut self,
        signer: Signer,
        address: IpAddr,
        body: Vec<u8>,
    ) -> Result<(), Problem> {
        let mut fields = Fields::new(&body);
        let slot = fields.id()?;
        let offer = fields.rest();
        if body.len() > wire::PAIR || !self.pair_bytes(offer) {
            return Err(Problem::Invalid);
        }
        let now = Instant::now();
        self.pairs.retain(|_, pair| now < pair.until);
        if let Some(pair) = self.pairs.get(&slot) {
            return if pair.owner == signer && pair.offer == offer {
                Ok(())
            } else {
                Err(Problem::Busy)
            };
        }
        let own = self
            .pairs
            .values()
            .filter(|pair| pair.owner == signer)
            .count();
        if own >= limits::PAIRS_PER_SIGNER {
            return Err(Problem::Busy);
        }
        if self.pairs.len() >= limits::PAIRS {
            let old = pairing_victim(&self.pairs).ok_or(Problem::Busy)?;
            self.pairs.remove(&old);
        }
        let placed = self.next();
        self.pairs.insert(
            slot,
            Pair {
                placed,
                owner: signer,
                until: now + limits::PAIR_LIFE,
                offer: offer.to_vec(),
                device: None,
                welcome: None,
                address,
            },
        );
        Ok(())
    }

    fn pair_bytes(&self, bytes: &[u8]) -> bool {
        bytes.first() == Some(&1) && bytes.len() > 41
    }

    fn welcome(&mut self, signer: Signer, frame: Frame) -> Result<Frame, Problem> {
        let mut fields = Fields::new(&frame.body);
        let slot = fields.id()?;
        let welcome = fields.rest();
        let read = frame.kind == Kind::TakeOffer;
        if read {
            fields.end()?;
        } else if frame.body.len() > wire::PAIR || !self.pair_bytes(welcome) {
            return Err(Problem::Invalid);
        }
        let pair = self
            .pairs
            .get_mut(&slot)
            .filter(|pair| Instant::now() < pair.until)
            .ok_or(Problem::Missing)?;
        if pair.device.is_some_and(|device| device != signer) {
            return Err(Problem::Missing);
        }
        if read {
            pair.device = Some(signer);
            return Ok(data(pair.offer.clone()));
        }
        if pair.device != Some(signer) {
            return Err(Problem::Forbidden);
        }
        match &pair.welcome {
            Some(saved) if saved != welcome => Err(Problem::Invalid),
            _ => {
                pair.welcome = Some(welcome.to_vec());
                Ok(done())
            }
        }
    }

    fn take_welcome(&mut self, signer: Signer, body: &[u8]) -> Result<Frame, Problem> {
        let slot = only_id(body)?;
        let pair = self
            .pairs
            .get_mut(&slot)
            .filter(|pair| pair.owner == signer && Instant::now() < pair.until)
            .ok_or(Problem::Missing)?;
        Ok(data(pair.welcome.clone().ok_or(Problem::Missing)?))
    }

    fn command(&mut self, device: u64, signer: Signer, body: Vec<u8>) -> Result<Frame, Problem> {
        let mut fields = Fields::new(&body);
        if fields.array::<1>()? != [1] {
            return Err(Problem::Invalid);
        }
        let machine = fields.id()?;
        if !letter(fields.rest()) {
            return Err(Problem::Invalid);
        }
        self.expire_routes();
        if !self.peers.contains_key(&device) {
            return Err(Problem::Closed);
        }
        let Some((id, peer)) = self.peers.iter().find(|(_, peer)| {
            !peer.checking_address && matches!(&peer.access, Access::Machine(id) if *id == machine)
        }) else {
            return Err(Problem::MachineOff);
        };
        if peer.confirmed != self.head() {
            return Err(Problem::ListChanged);
        }
        let connection = *id;
        let now = Instant::now();
        if self
            .routes
            .values()
            .filter(|route| route.signer == signer && route.machine == machine)
            .count()
            >= limits::COMMANDS_PER_DEVICE
        {
            return Err(Problem::Busy);
        }
        let mut token: [u8; 16] = login::challenge().map_err(|_| Problem::Busy)?[..16]
            .try_into()
            .unwrap();
        while self.routes.contains_key(&token) {
            token = login::challenge().map_err(|_| Problem::Busy)?[..16]
                .try_into()
                .unwrap();
        }
        let mut outgoing = Vec::with_capacity(token.len() + body.len());
        outgoing.extend_from_slice(&token);
        outgoing.extend_from_slice(&body);
        if outgoing.len() >= wire::COMMAND {
            return Err(Problem::Invalid);
        }
        self.peers[&connection]
            .out
            .send(Frame::new(Kind::ForwardCommand, outgoing), false)?;
        self.routes.insert(
            token,
            Route {
                device,
                signer,
                machine,
                until: now + wire::ROUTE_LIFE,
            },
        );
        Ok(Frame::new(Kind::Ok, token.to_vec()))
    }

    fn answer(&mut self, machine: u64, body: Vec<u8>) -> Result<(), Problem> {
        let mut fields = Fields::new(&body);
        let token = fields.array::<16>()?;
        if !letter(fields.rest()) {
            return Err(Problem::Invalid);
        }
        self.expire_routes();
        let peer = self.peers.get(&machine).ok_or(Problem::Missing)?;
        let Access::Machine(machine) = &peer.access else {
            return Err(Problem::Forbidden);
        };
        let route = self
            .routes
            .get(&token)
            .filter(|route| route.machine == *machine && Instant::now() < route.until)
            .ok_or(Problem::Missing)?;
        if peer.confirmed != self.head() {
            return Err(Problem::ListChanged);
        }
        let device = route.device;
        self.routes.remove(&token);
        self.send(device, Frame::new(Kind::ForwardAnswer, body));
        Ok(())
    }

    fn delete(&mut self, machine: &Id, session: &Id) -> Result<(), Problem> {
        if self.db.delete(machine, session)? {
            self.copy_news(machine, session);
            crate::log(format_args!("A session copy was deleted."));
        }
        Ok(())
    }

    fn inventory(&self, machine: &Id, cursor: &[u8], with_state: bool) -> Result<Vec<u8>, Problem> {
        let after = if cursor.is_empty() {
            None
        } else {
            Some(only_id(cursor)?)
        };
        self.db
            .inventory(machine, after.as_ref().map_or("", Id::as_str), with_state)
    }

    fn copy(&self, access: &Access, frame: Frame) -> Result<Vec<u8>, Problem> {
        let mut fields = Fields::new(&frame.body);
        let machine = fields.id()?;
        if matches!(access, Access::Machine(id) if *id != machine) {
            return Err(Problem::Forbidden);
        }
        let session = fields.id()?;
        match frame.kind {
            Kind::Entries => {
                let after = fields.number()?;
                fields.end()?;
                self.db.entries(&machine, &session, after)
            }
            Kind::Envelopes => {
                let after = fields.rest();
                if !after.is_empty() && after.len() != 24 {
                    return Err(Problem::Invalid);
                }
                self.db.envelopes(&machine, &session, after)
            }
            Kind::SessionState => {
                fields.end()?;
                self.db.state(&machine, &session)
            }
            _ => unreachable!(),
        }
    }
}

fn link_page(view: &essorun_core::members::ServerView<'_>, more: bool, public: bool) -> Vec<u8> {
    let mut out = vec![u8::from(more)];
    put_part(
        &mut out,
        if public {
            &[]
        } else {
            view.letter.unwrap_or_default()
        },
    );
    put_part(
        &mut out,
        if public {
            &[]
        } else {
            view.copy.unwrap_or_default()
        },
    );
    let mut records = Vec::new();
    if !public {
        for entry in &view.let_ins {
            put_part(&mut records, entry);
        }
    }
    put_part(&mut out, &records);
    for link in &view.links {
        put_part(&mut out, link);
    }
    out
}

fn check_final_page(change: &Change) -> Result<(), Problem> {
    let head = change.link();
    let letter = head
        .devices()
        .iter()
        .filter_map(|member| change.letter_for(member.device.signer))
        .map(<[u8]>::len)
        .max()
        .unwrap_or(0);
    // Flag and four parts, including space for future recovery-use records.
    let bytes = 1
        + 4 * 4
        + head.to_bytes().len()
        + change.copy().len()
        + letter
        + limits::RECOVERY_RECORDS_BYTES;
    if bytes >= wire::CHANGE {
        Err(Problem::Invalid)
    } else {
        Ok(())
    }
}

fn computer(state: &ServerState, signer: Signer) -> bool {
    device_kind(state, signer) == Ok(MemberKind::Computer)
}

pub(super) fn device_kind(state: &ServerState, signer: Signer) -> Result<MemberKind, Problem> {
    state
        .head()
        .devices()
        .iter()
        .find(|member| member.device.signer == signer)
        .map(|member| member.kind)
        .ok_or(Problem::Forbidden)
}

fn only_id(body: &[u8]) -> Result<Id, Problem> {
    let mut fields = Fields::new(body);
    let id = fields.id()?;
    fields.end()?;
    Ok(id)
}

fn number(body: &[u8]) -> Result<u64, Problem> {
    Ok(u64::from_be_bytes(
        body.try_into().map_err(|_| Problem::Invalid)?,
    ))
}

fn empty(body: &[u8]) -> Result<(), Problem> {
    if body.is_empty() {
        Ok(())
    } else {
        Err(Problem::Invalid)
    }
}

fn done() -> Frame {
    Frame::empty(Kind::Ok)
}
fn data(body: Vec<u8>) -> Frame {
    Frame::new(Kind::Data, body)
}

fn refused(error: Refused) -> Problem {
    match error {
        Refused::ListChanged | Refused::OtherMembers => Problem::ListChanged,
        _ => Problem::Invalid,
    }
}

fn letter(bytes: &[u8]) -> bool {
    // Core sealed box version, ephemeral public key, and authentication tag.
    bytes.first() == Some(&1) && bytes.len() > 1 + 32 + 16
}

fn pairing_victim(pairs: &HashMap<Id, Pair>) -> Option<Id> {
    let mut groups = HashMap::<_, usize>::new();
    for pair in pairs.values() {
        *groups.entry(pair.address).or_default() += 1;
    }
    pairs
        .iter()
        .filter(|(_, pair)| pair.device.is_none())
        .min_by_key(|(_, pair)| (std::cmp::Reverse(groups[&pair.address]), pair.placed))
        .map(|(slot, _)| slot.clone())
}
