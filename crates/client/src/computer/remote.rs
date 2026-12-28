//! One selected machine. Every call pins the computer pairing and the machine
//! ID, follows the signed list, and sends at most one daemon command.

mod copies;
pub use copies::{CopyProblem, HistoryGap, RemoteEvent, RemoteFollow, SessionCopy, SessionListing};
mod saved;
pub use saved::{RequestClass, SavedKind, SavedReview, SavedSummary, request_class};
#[cfg(test)]
mod tests;

use std::{io, path::PathBuf};

use essorun_connection::{Fields, Frame, Kind, Problem as ServerProblem, limits};
use essorun_core::{
    api::{Moment, Problem, Reply, Request},
    command::{Command, LockedAnswer},
    id::Id,
    name::Name,
};
use tokio::time::timeout;

use super::{Computer, Error as ComputerError, membership::Current, wire};
use crate::{Error, Failure};

const LIFETIME: u16 = 60;

/// A named machine in the computer's verified list. Clones keep the same
/// selection even when another device gives a different machine the same name.
#[derive(Clone, Debug)]
pub struct RemoteMachine {
    base: PathBuf,
    pairing: Id,
    machine: Id,
    name: Name,
}

impl Computer {
    pub async fn machine(&mut self, name: &str) -> Result<RemoteMachine, ComputerError> {
        let (list, id) = match self.read_current().await {
            Ok(Current { list, id, .. }) => (list, id),
            Err(error @ (ComputerError::Offline(_) | ComputerError::NoAnswer(_))) => {
                let profile = self.vault.state.active.as_ref().ok_or(error)?;
                (profile.list()?, profile.id.clone())
            }
            Err(error) => return Err(error),
        };
        let machines = list.members().machines();
        let machine = if let Some(machine) = machines.iter().find(|one| one.id.as_str() == name) {
            machine
        } else {
            let mut matching = machines
                .iter()
                .filter(|one| list.name_of(one).as_str() == name);
            let one = matching.next().ok_or(ComputerError::NoSuchMember)?;
            if matching.next().is_some() {
                return Err(ComputerError::AmbiguousMember);
            }
            one
        };
        Ok(RemoteMachine {
            base: self.vault.base()?.into(),
            pairing: id,
            machine: machine.id.clone(),
            name: list.name_of(machine),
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
        if current.list.present_signer(&self.machine).is_none() {
            return Err(Error::NotSent(Failure::Refused(Problem::NotFound {
                what: "machine in the signed list".into(),
                name: self.machine.to_string(),
            })));
        }
        Ok(current)
    }

    /// Request the same replies as the local line. History requests read
    /// verified server copies. Mutations never replay from this call.
    pub async fn ask(&self, request: &Request) -> Result<Reply, Error> {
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
            Request::AddProject(_) | Request::RemoveProject { .. } => Err(invalid(
                "manage project folders on the machine that owns them",
            )),
            _ => self.command(request, false).await,
        }
    }

    async fn command(&self, request: &Request, saved_only: bool) -> Result<Reply, Error> {
        let mut computer = self.computer()?;
        let saved = self.save_request(&computer, request, saved_only)?;
        let mut current = self
            .connect(&mut computer)
            .await
            .map_err(|error| saved.previous_outcome(error))?;
        let order = Command {
            id: Id::random(),
            from: current.keys.id().signer,
            to: self.machine.clone(),
            sent: Moment::now(),
            lifetime_seconds: LIFETIME,
            request: request.clone(),
        };
        let locked = order
            .lock(&current.keys.signing, &current.list)
            .map_err(|error| saved.previous_outcome(invalid(error)))?;
        let body = locked.to_bytes();
        if body.len() + 17 >= limits::COMMAND {
            return Err(saved.previous_outcome(invalid("the command is too large")));
        }
        saved.sending(&computer)?;
        let frame = current
            .peer
            .ask(Frame::new(Kind::Command, body))
            .await
            .map_err(after_wire)?;
        let route = match (frame.kind, frame.body.as_slice()) {
            (Kind::Ok, route) if route.len() == 16 => route,
            (Kind::Error, [problem]) => {
                let problem = ServerProblem::try_from(*problem).map_err(after_wire)?;
                saved.refused(&computer);
                return Err(saved.previous_outcome(server_refusal(problem)));
            }
            _ => return Err(Error::Uncertain(Failure::UnexpectedReply)),
        };
        let wait = crate::local::reply_wait(request).min(limits::ROUTE_LIFE);
        let result = timeout(wait, async {
            loop {
                let event = current.peer.receive().await.map_err(after_wire)?;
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
                    Reply::Problem(problem) => Err(Error::Refused(problem)),
                    reply if saved.matches_reply(&reply) => Ok(reply),
                    _ => Err(Error::Uncertain(Failure::UnexpectedReply)),
                };
            }
        })
        .await
        .map_err(|_| no_answer("the reply timed out"))?;
        match &result {
            Ok(_) => saved.answered(&computer, self),
            Err(Error::Refused(problem)) if saved::definite_refusal(problem) => {
                saved.refused(&computer)
            }
            _ => {}
        }
        result.map_err(|error| saved.previous_outcome(error))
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

fn invalid(error: impl ToString) -> Error {
    Error::InvalidRequest(io::Error::other(error.to_string()))
}

fn before(error: impl Into<ComputerError>) -> Error {
    let error = error.into();
    let failure = match error {
        ComputerError::Offline(error) => Failure::Offline(io::Error::other(error)),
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
