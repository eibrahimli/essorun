//! One selected machine. Every call pins the computer pairing and the machine
//! ID, follows the signed list, and sends at most one daemon command.

mod copies;
pub use copies::{
    CopyProblem, ForgetCopies, ForgottenCopies, HistoryGap, RemoteEvent, RemoteFollow, SessionCopy,
    SessionListing,
};
mod saved;
pub use saved::{RequestClass, SavedKind, SavedReview, SavedSummary, request_class};
#[cfg(test)]
mod tests;

use std::{io, path::PathBuf, time::Duration};

use essorun_connection::{Fields, Frame, Kind, Problem as ServerProblem, limits};
use essorun_core::{
    api::{Moment, Problem, Reply, Request},
    command::{Command, LockedAnswer},
    id::Id,
    name::Name,
};
use tokio::time::{Instant, sleep, sleep_until, timeout, timeout_at};

use super::{Computer, Error as ComputerError, membership::Current, wire};
use crate::{Error, Failure};

const LIFETIME: u16 = 60;
const CONNECT_AGAIN_FOR: Duration = Duration::from_secs(4);
const CONNECT_AGAIN_AFTER: Duration = Duration::from_millis(250);
const PROGRESS_AFTER: Duration = Duration::from_secs(5);

/// Progress of one submission. An ID is present for requests kept for retry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandProgress {
    Prepared {
        id: Option<Id>,
        may_have_arrived: bool,
    },
    Sending {
        id: Option<Id>,
    },
    NoAnswerYet {
        id: Option<Id>,
    },
}

/// A named machine in the computer's verified list. Clones keep the same
/// selection even when another device gives a different machine the same name.
#[derive(Clone, Debug)]
pub struct RemoteMachine {
    base: PathBuf,
    pairing: Id,
    machine: Id,
    name: Name,
    former: bool,
    added_by: Option<Name>,
}

impl Computer {
    pub async fn machine(&mut self, name: &str) -> Result<RemoteMachine, ComputerError> {
        self.select_machine(name, false).await
    }

    /// Select a machine for reading copies, including one that left the list.
    pub async fn history_machine(&mut self, name: &str) -> Result<RemoteMachine, ComputerError> {
        self.select_machine(name, true).await
    }

    async fn select_machine(
        &mut self,
        name: &str,
        include_former: bool,
    ) -> Result<RemoteMachine, ComputerError> {
        let (list, id) = match self.read_current().await {
            Ok(Current { list, id, .. }) => (list, id),
            Err(error)
                if offline_login(&error)
                    || matches!(error, ComputerError::NoAnswer(_) | ComputerError::Lookup(_)) =>
            {
                let profile = self.vault.state.active.as_ref().ok_or(error)?;
                (profile.list()?, profile.id.clone())
            }
            Err(error) => return Err(error),
        };
        let current = list.members().machines();
        let machines = || current.iter().chain(list.former_machines());
        let machine = if let Some(machine) = machines().find(|one| one.id.as_str() == name) {
            machine
        } else {
            let active_name = current.iter().any(|one| list.name_of(one).as_str() == name);
            let mut matching = machines().filter(|one| {
                list.name_of(one).as_str() == name
                    && (!active_name || list.present_signer(&one.id).is_some())
            });
            let one = matching.next().ok_or(ComputerError::NoSuchMember)?;
            if matching.next().is_some() {
                return Err(ComputerError::AmbiguousMember);
            }
            one
        };
        let former = list.removed_machine(&machine.id).is_some();
        if former && !include_former {
            return Err(ComputerError::FormerMachine);
        }
        Ok(RemoteMachine {
            base: self.vault.base()?.into(),
            pairing: id,
            machine: machine.id.clone(),
            name: list.name_of(machine),
            former,
            added_by: list.adder_name(machine),
        })
    }
}

impl RemoteMachine {
    pub fn id(&self) -> &Id {
        &self.machine
    }

    pub fn name(&self) -> &Name {
        &self.name
    }

    pub fn is_former(&self) -> bool {
        self.former
    }

    pub fn added_by(&self) -> Option<&Name> {
        self.added_by.as_ref()
    }

    fn computer(&self) -> Result<Computer, Error> {
        let computer = Computer::open(&self.base).map_err(before)?;
        if computer.vault.state.active.as_ref().map(|one| &one.id) != Some(&self.pairing) {
            return Err(before(ComputerError::StaleReview));
        }
        Ok(computer)
    }

    async fn connect(&self, computer: &mut Computer) -> Result<Current, Error> {
        let current = computer.read_current().await.map_err(before)?;
        if current.id != self.pairing {
            return Err(before(ComputerError::StaleReview));
        }
        if current.list.present_signer(&self.machine).is_none()
            && current.list.removed_machine(&self.machine).is_none()
        {
            return Err(before(ComputerError::NoSuchMember));
        }
        Ok(current)
    }

    /// Request the same replies as the local line. History requests read
    /// verified server copies. Mutations never replay from this call.
    pub async fn ask(&self, request: &Request) -> Result<Reply, Error> {
        self.ask_with_progress(request, |_| {}).await
    }

    /// Ask once, with progress for commands that wait for an answer.
    pub async fn ask_with_progress(
        &self,
        request: &Request,
        mut progress: impl FnMut(CommandProgress),
    ) -> Result<Reply, Error> {
        match request {
            Request::Sessions { archived } => {
                let listing = self.sessions(*archived).await?;
                if let Some(problem) = listing.problems.into_iter().next() {
                    return Err(problem.reason);
                }
                Ok(Reply::Sessions(
                    listing
                        .sessions
                        .into_iter()
                        .map(|copy| copy.history.session)
                        .collect(),
                ))
            }
            Request::Read {
                session,
                after,
                most,
            } => {
                let copy = self.read(session, *after, *most).await?;
                if let Some(gap) = copy.gaps.first() {
                    return Err(invalid(gap));
                }
                Ok(Reply::History {
                    session: copy.history.session,
                    entries: copy.history.entries,
                })
            }
            Request::Follow { .. } => Err(invalid("use the history stream")),
            Request::Watch => Err(invalid("machine news uses the local line")),
            Request::AddProject(_) | Request::ChangeProject(_) | Request::RemoveProject { .. } => {
                Err(invalid(
                    "manage project folders on the machine that owns them",
                ))
            }
            _ => self.command(request, false, &mut progress).await,
        }
    }

    async fn connect_before_sending(&self, computer: &mut Computer) -> Result<Current, Error> {
        let deadline = Instant::now() + CONNECT_AGAIN_FOR;
        let mut result = self.connect(computer).await;
        while matches!(
            &result,
            Err(Error::NotSent(
                Failure::Offline(_) | Failure::NoAnswer(_) | Failure::Lookup(_)
            ))
        ) && Instant::now() + CONNECT_AGAIN_AFTER < deadline
        {
            sleep(CONNECT_AGAIN_AFTER).await;
            match timeout_at(deadline, self.connect(computer)).await {
                Ok(next) => result = next,
                Err(_) => break,
            }
        }
        result
    }

    async fn command(
        &self,
        request: &Request,
        saved_only: bool,
        progress: &mut impl FnMut(CommandProgress),
    ) -> Result<Reply, Error> {
        if self.former {
            return Err(former_refusal());
        }
        let mut computer = self.computer()?;
        let saved = self.save_request(&computer, request, saved_only)?;
        let id = match request_class(request) {
            RequestClass::Saved { id, .. } => Some(id.clone()),
            _ => None,
        };
        progress(CommandProgress::Prepared {
            id: id.clone(),
            may_have_arrived: saved.attempted(),
        });
        let mut current = self
            .connect_before_sending(&mut computer)
            .await
            .map_err(|error| saved.previous_outcome(error))?;
        if current.list.present_signer(&self.machine).is_none() {
            return Err(saved.previous_outcome(former_refusal()));
        }
        let order = Command {
            id: Id::random(),
            from: current.keys.id().signer,
            to: self.machine.clone(),
            sent: Moment::now(),
            lifetime_seconds: LIFETIME,
            request: saved.request(request).clone(),
        };
        let locked = order
            .lock(&current.keys.signing, &current.list)
            .map_err(|error| saved.previous_outcome(invalid(error)))?;
        let body = locked.to_bytes();
        if body.len() + 17 >= limits::COMMAND {
            return Err(saved.previous_outcome(invalid("the command is too large")));
        }
        saved.sending(&computer)?;
        progress(CommandProgress::Sending { id: id.clone() });
        let sent = Instant::now();
        let result = {
            let answer = self.answer(&mut current, &order, body, &saved, sent);
            tokio::pin!(answer);
            tokio::select! {
                biased;
                result = &mut answer => result,
                _ = sleep_until(sent + PROGRESS_AFTER) => {
                    progress(CommandProgress::NoAnswerYet { id });
                    answer.await
                }
            }
        };
        match &result {
            Ok(_) => saved.answered(&computer, self),
            Err(Error::NotSent(_)) => saved.refused(&computer),
            Err(Error::Refused(problem)) if saved::definite_refusal(problem) => {
                saved.refused(&computer)
            }
            _ => {}
        }
        // A later login can retry the address update if local storage is busy.
        // Keep the command's own outcome.
        let _ = computer.save_door(&current.id, current.address_generation, &current.peer);
        result.map_err(|error| saved.previous_outcome(error))
    }

    async fn answer(
        &self,
        current: &mut Current,
        order: &Command,
        body: Vec<u8>,
        saved: &saved::Saved,
        sent: Instant,
    ) -> Result<Reply, Error> {
        current.peer.clear_machine_news();
        let frame = current
            .peer
            .ask(Frame::new(Kind::Command, body))
            .await
            .map_err(after_wire)?;
        let route = match (frame.kind, frame.body.as_slice()) {
            (Kind::Ok, route) if route.len() == 16 => route,
            (Kind::Error, [problem]) => {
                let problem = ServerProblem::try_from(*problem).map_err(after_wire)?;
                return Err(server_refusal(problem));
            }
            _ => return Err(Error::Uncertain(Failure::UnexpectedReply)),
        };
        let wait = crate::local::reply_wait(&order.request).min(limits::ROUTE_LIFE);
        let expiry = sent + Duration::from_secs(u64::from(LIFETIME));
        timeout(wait, async {
            let mut connection_changed = false;
            loop {
                let event = tokio::select! {
                    biased;
                    event = current.peer.receive() => event.map_err(after_wire)?,
                    _ = sleep_until(expiry), if connection_changed => {
                        return Err(no_answer("the server reported a connection change for this machine"));
                    }
                };
                if event.kind == Kind::MachineChanged {
                    let mut fields = Fields::new(&event.body);
                    connection_changed |= fields.id().map_err(after_wire)? == self.machine;
                }
                if event.kind != Kind::ForwardAnswer {
                    continue;
                }
                let mut fields = Fields::new(&event.body);
                if fields.take(16).map_err(after_wire)? != route {
                    return Err(Error::Uncertain(Failure::UnexpectedReply));
                }
                if fields.rest().is_empty() {
                    return Err(no_answer("the server closed the route"));
                }
                let answer = LockedAnswer::from_bytes(fields.rest())
                    .open(&current.keys.lock, &current.list, &self.machine, &order.id)
                    .map_err(|_| Error::Uncertain(Failure::UnexpectedReply))?;
                return match answer.reply {
                    Reply::Problem(problem @ Problem::UncertainOutcome { .. }) => {
                        Err(Error::Uncertain(Failure::Refused(problem)))
                    }
                    Reply::Problem(problem) => Err(Error::Refused(problem)),
                    reply if saved.matches_reply(&reply) => Ok(reply),
                    _ => Err(Error::Uncertain(Failure::UnexpectedReply)),
                };
            }
        })
        .await
        .map_err(|_| no_answer("the reply timed out"))?
    }

    pub async fn online(&self) -> Result<bool, Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        self.presence(&mut current).await
    }

    async fn presence(&self, current: &mut Current) -> Result<bool, Error> {
        let bytes = wire::ask(&mut current.peer, Frame::empty(Kind::Presence), Kind::Data)
            .await
            .map_err(before)?;
        let mut fields = Fields::new(&bytes);
        if fields.array::<32>().map_err(before)? != current.list.members().name().to_bytes() {
            return Err(before(ComputerError::ListChanged));
        }
        let mut present = false;
        while !fields.rest().is_empty() {
            present |= fields.id().map_err(before)? == self.machine;
        }
        Ok(present)
    }
}

fn former_refusal() -> Error {
    Error::NotSent(Failure::Refused(Problem::other(
        "the machine is out of the signed list",
    )))
}

fn invalid(error: impl ToString) -> Error {
    Error::InvalidRequest(io::Error::other(error.to_string()))
}

fn offline_login(error: &ComputerError) -> bool {
    match error {
        ComputerError::Offline(_) => true,
        ComputerError::LoginRefused(error) | ComputerError::LoginProblem(error) => {
            error.retryable_login()
        }
        _ => false,
    }
}

fn before(error: impl Into<ComputerError>) -> Error {
    let error = error.into();
    let failure = match error {
        ComputerError::Offline(error) => Failure::Offline(io::Error::other(error)),
        ComputerError::LoginRefused(error) | ComputerError::LoginProblem(error)
            if error.retryable_login() =>
        {
            Failure::Offline(io::Error::other(error))
        }
        ComputerError::Lookup(error) => Failure::Lookup(error),
        ComputerError::NoAnswer(error) => Failure::NoAnswer(io::Error::other(error)),
        ComputerError::Protocol => Failure::UnexpectedReply,
        error => Failure::Refused(Problem::other(error.to_string())),
    };
    Error::NotSent(failure)
}

fn after_wire(error: essorun_connection::Error) -> Error {
    match error {
        essorun_connection::Error::Invalid => Error::Uncertain(Failure::UnexpectedReply),
        error => no_answer(error),
    }
}

fn no_answer(error: impl ToString) -> Error {
    Error::Uncertain(Failure::NoAnswer(io::Error::other(error.to_string())))
}

fn server_refusal(problem: ServerProblem) -> Error {
    let failure = if problem == ServerProblem::MachineOff {
        Failure::Offline(io::Error::other(
            "the server reports that the machine is offline",
        ))
    } else {
        Failure::Refused(Problem::other(problem.text()))
    };
    Error::NotSent(failure)
}
