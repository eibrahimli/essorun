use essorun_connection::{Fields, put_part};
use essorun_core::{
    Refused, devices::Agreement, entry::SealedEntry, envelope::SessionEnvelope, members::Change,
};

use super::*;

impl Service {
    pub fn handle(&mut self, peer: u64, frame: Frame) -> bool {
        let Some(connection) = self.peers.get(&peer) else {
            return false;
        };
        let signer = connection.signer;
        let access = Access::from(self.members.as_ref(), signer);
        if connection.access != access {
            self.cut(peer);
            return false;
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
                    eprintln!("{}", problem.text());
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
            Answer, Begin, CatchUp, Change, Command, Confirm, Confirmations, Delete, Entries,
            Entry, Envelope, Envelopes, Forget, Inventory, LetIn, Links, Offer, PairWelcome, Ping,
            Pong, RestoreChange, SessionState, Start, TakeOffer, TakeWelcome, WordsState,
        };
        let result = if frame.kind == Ping {
            Some(Frame::empty(Pong))
        } else if frame.kind == Pong {
            None
        } else if frame.kind == Begin {
            if matches!(access, Access::Machine(_) | Access::Words) {
                return Err(Problem::Forbidden);
            }
            empty(&frame.body)?;
            let approval = self
                .approval
                .as_ref()
                .filter(|a| Instant::now() < a.until)
                .ok_or(Problem::Forbidden)?;
            self.peers.get_mut(&peer).unwrap().setup = Some(approval.ticket);
            Some(done())
        } else if setup && matches!(frame.kind, Start | CatchUp | RestoreChange) {
            return self.setup_request(peer, signer, frame);
        } else if self.restoring {
            if setup && frame.kind == Links {
                Some(data(self.links(signer, &frame.body, true)?))
            } else {
                return Err(Problem::Closed);
            }
        } else {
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
                    eprintln!("Recovery access recorded.");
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
                (Access::Unknown, Offer) => {
                    self.offer(signer, frame.body)?;
                    Some(done())
                }
                (Access::Device(_), TakeOffer | PairWelcome) => Some(self.welcome(signer, frame)?),
                (Access::Unknown | Access::Device(_) | Access::Machine(_), TakeWelcome) => {
                    Some(self.take_welcome(signer, &frame.body)?)
                }
                (Access::Device(_), Command) => Some(self.command(peer, frame.body)?),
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
                (Access::Machine(machine), Delete) => {
                    let session = only_id(&frame.body)?;
                    self.delete(machine, &session)?;
                    Some(done())
                }
                (Access::Device(_), Forget) => {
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
                    Some(data(self.inventory(machine, &frame.body)?))
                }
                (Access::Device(_) | Access::LetIn, Inventory) => {
                    let mut fields = Fields::new(&frame.body);
                    let machine = fields.id()?;
                    Some(data(self.inventory(&machine, fields.rest())?))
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
        let (view, more) = self.saved()?.view_page(signer, number, limits::LINK_ROWS);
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
        let mut let_ins = Vec::new();
        if !public {
            for entry in view.let_ins {
                put_part(&mut let_ins, entry);
            }
        }
        put_part(&mut out, &let_ins);
        for link in view.links {
            put_part(&mut out, link);
        }
        if out.len() >= wire::CHANGE {
            return Err(Problem::Storage);
        }
        Ok(out)
    }

    fn setup_request(
        &mut self,
        peer: u64,
        signer: Signer,
        frame: Frame,
    ) -> Result<Option<Frame>, Problem> {
        let approval = self.approval.as_mut().ok_or(Problem::Forbidden)?;
        if approval.show.is_none() {
            return Err(Problem::Busy);
        }
        match (approval.mode, frame.kind) {
            (StartMode::First | StartMode::New, Kind::Start) => {
                let state = ServerState::start(&frame.body).map_err(refused)?;
                let kind = device_kind(&state, signer)?;
                if state.head().signer() != signer {
                    return Err(Problem::Forbidden);
                }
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
                let mut stage = match &approval.staged {
                    Some((owner, state)) if *owner == peer => state.clone(),
                    Some(_) => return Err(Problem::Busy),
                    None => original.clone(),
                };
                stage.catch_up(&links).map_err(refused)?;
                approval.staged = Some((peer, stage));
                Ok(Some(done()))
            }
            (StartMode::Restore, Kind::RestoreChange) => {
                let mut state = match &approval.staged {
                    Some((owner, state)) if *owner == peer => state.clone(),
                    Some(_) => return Err(Problem::Busy),
                    None => self.members.as_ref().ok_or(Problem::Missing)?.clone(),
                };
                let draft = Change::from_bytes(&frame.body).map_err(refused)?;
                if draft.link().signer() != signer || draft.link().number() <= state.head().number()
                {
                    return Err(Problem::Forbidden);
                }
                device_kind(&state, signer)?;
                state.apply(&frame.body).map_err(refused)?;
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
        state.apply(bytes).map_err(refused)?;
        self.db.save_members(&state, false, false)?;
        self.changes.push_back((now, signer));
        self.members = Some(state);
        self.fence(false);
        self.members_news();
        eprintln!("Membership change saved.");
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

    fn offer(&mut self, signer: Signer, body: Vec<u8>) -> Result<(), Problem> {
        let mut fields = Fields::new(&body);
        let slot = fields.id()?;
        let offer = fields.rest();
        if !self.pair_bytes(offer) {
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
        if self.pairs.len() >= limits::PAIRS || own >= limits::PAIRS_PER_SIGNER {
            return Err(Problem::Busy);
        }
        self.pairs.insert(
            slot,
            Pair {
                owner: signer,
                until: now + limits::PAIR_LIFE,
                offer: offer.to_vec(),
                device: None,
                welcome: None,
                taken: false,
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
        } else if !self.pair_bytes(welcome) {
            return Err(Problem::Invalid);
        }
        let pair = self
            .pairs
            .get_mut(&slot)
            .filter(|pair| Instant::now() < pair.until)
            .ok_or(Problem::Missing)?;
        if pair.taken || pair.device.is_some_and(|device| device != signer) {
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
        let welcome = pair.welcome.take().ok_or(Problem::Missing)?;
        pair.taken = true;
        Ok(data(welcome))
    }

    fn command(&mut self, device: u64, body: Vec<u8>) -> Result<Frame, Problem> {
        let mut fields = Fields::new(&body);
        if fields.array::<1>()? != [1] {
            return Err(Problem::Invalid);
        }
        let machine = fields.id()?;
        if !letter(fields.rest()) {
            return Err(Problem::Invalid);
        }
        let Some((id, peer)) = self
            .peers
            .iter()
            .find(|(_, peer)| matches!(&peer.access, Access::Machine(id) if *id == machine))
        else {
            return Err(Problem::MachineOff);
        };
        if peer.confirmed != self.head() {
            return Err(Problem::ListChanged);
        }
        let machine = *id;
        let now = Instant::now();
        self.routes.retain(|_, route| now < route.until);
        if self
            .routes
            .values()
            .filter(|route| route.device == device)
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
        if !self.send(machine, Frame::new(Kind::ForwardCommand, outgoing)) {
            return Err(Problem::MachineOff);
        }
        self.routes.insert(
            token,
            Route {
                device,
                machine,
                until: now + limits::ROUTE_LIFE,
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
        let route = self
            .routes
            .get(&token)
            .filter(|route| route.machine == machine && Instant::now() < route.until)
            .ok_or(Problem::Missing)?;
        let device = route.device;
        self.routes.remove(&token);
        self.send(device, Frame::new(Kind::ForwardAnswer, body));
        Ok(())
    }

    fn delete(&mut self, machine: &Id, session: &Id) -> Result<(), Problem> {
        if self.db.delete(machine, session)? {
            self.copy_news(machine, session);
            eprintln!("A session copy was deleted.");
        }
        Ok(())
    }

    fn inventory(&self, machine: &Id, cursor: &[u8]) -> Result<Vec<u8>, Problem> {
        let after = if cursor.is_empty() {
            None
        } else {
            Some(only_id(cursor)?)
        };
        self.db
            .inventory(machine, after.as_ref().map_or("", Id::as_str))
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

fn device_kind(state: &ServerState, signer: Signer) -> Result<MemberKind, Problem> {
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
