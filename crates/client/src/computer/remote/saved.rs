//! Request IDs come from the caller. A retry explicitly reads the saved request
//! so its ID and content stay together, even across a process exit.

use std::{fs, fs::File};

use essorun_core::{
    api::{Reply, Request},
    id::Id,
};
use nix::{fcntl::Flock, unistd::fsync};
use serde::{Deserialize, Serialize};

use super::{Computer, Error, Failure, RemoteMachine, invalid, no_answer};

const MAX_SAVED: u64 = 16 * 1024 * 1024 + 4096;

/// Replay policy for requests sent as daemon commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestClass<'a> {
    ReadOnly,
    Saved { id: &'a Id, piece: u64 },
    Once,
}

pub fn request_class(request: &Request) -> RequestClass<'_> {
    use Request::*;
    let (id, piece) = match request {
        Status
        | AgentSettings { .. }
        | Projects
        | Jobs
        | Runs { .. }
        | Sessions { .. }
        | Read { .. }
        | Watch
        | Follow { .. } => return RequestClass::ReadOnly,
        Start(new) => (&new.id, 0),
        Say { id, .. } | RunJob { id, .. } => (id, 0),
        AddJob(job) => (&job.id, 0),
        AddFile { id, offset, .. } => (id, *offset),
        AddProject(_)
        | RemoveProject { .. }
        | Answer { .. }
        | Cancel { .. }
        | Continue { .. }
        | Set { .. }
        | Rename { .. }
        | Archive { .. }
        | Unarchive { .. }
        | Delete { .. }
        | DeleteReviewed(_)
        | ChangeJob(_)
        | PauseJob { .. }
        | RemoveJob { .. }
        | RetryRun { .. } => return RequestClass::Once,
    };
    RequestClass::Saved { id, piece }
}

#[derive(Serialize, Deserialize)]
struct Record {
    request: Request,
}

struct SavedRequest {
    name: String,
    record: Record,
    attempted: bool,
    _guard: Flock<File>,
}

pub(super) struct Saved(Option<SavedRequest>);

impl RemoteMachine {
    fn request_prefix(&self, id: &Id) -> String {
        format!("request.{}.{}.{id}.", self.pairing, self.machine)
    }

    /// Keep a retryable request before any of its bytes are sent.
    pub fn prepare(&self, request: &Request) -> Result<(), Error> {
        let computer = self.computer()?;
        self.save_request(&computer, request)?;
        Ok(())
    }

    /// Read the outstanding requests with this ID. File pieces are in order.
    /// Call [Self::ask] explicitly for each request the user wants to retry.
    pub fn pending(&self, id: &Id) -> Result<Vec<Request>, Error> {
        let computer = self.computer()?;
        self.saved_names(&computer, id)?
            .into_iter()
            .filter_map(|name| {
                computer
                    .vault
                    .read_record::<Record>(&name, MAX_SAVED)
                    .transpose()
            })
            .map(|record| record.map(|record| record.request).map_err(invalid))
            .collect()
    }

    fn saved_names(&self, computer: &Computer, id: &Id) -> Result<Vec<String>, Error> {
        let prefix = self.request_prefix(id);
        let mut names = Vec::new();
        for entry in fs::read_dir(&computer.vault.folder).map_err(invalid)? {
            let name = entry.map_err(invalid)?.file_name();
            if let Some(name) = name.to_str()
                && name
                    .strip_prefix(&prefix)
                    .is_some_and(|part| part.parse::<u64>().is_ok())
            {
                names.push(name.to_owned());
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    /// Retry an outstanding request explicitly, including its original file pieces.
    pub async fn retry(&self, id: &Id) -> Result<Reply, Error> {
        let requests = self.pending(id)?;
        if requests.is_empty() {
            return Err(invalid(
                "there is no pending request with that ID on this machine. Check its sessions or jobs for an earlier result",
            ));
        }
        let mut reply = Reply::Done;
        for request in &requests {
            for file in files(request) {
                for piece in self.pending(file)? {
                    if self.ask(&piece).await? != Reply::Done {
                        return Err(Error::Uncertain(Failure::UnexpectedReply));
                    }
                }
            }
            reply = self.ask(request).await?;
        }
        Ok(reply)
    }

    pub(super) fn clean_files(&self, computer: &Computer, request: &Request) {
        for file in files(request) {
            if let Ok(names) = self.saved_names(computer, file) {
                for name in names {
                    if let Ok(_lock) = computer.vault.lock(&format!("{name}.lock")) {
                        forget(computer, &name);
                    }
                }
            }
        }
    }

    pub(super) fn save_request(
        &self,
        computer: &Computer,
        request: &Request,
    ) -> Result<Saved, Error> {
        let RequestClass::Saved { id, piece } = request_class(request) else {
            return Ok(Saved(None));
        };
        let name = format!("{}{:020}", self.request_prefix(id), piece);
        let guard = computer
            .vault
            .lock(&format!("{name}.lock"))
            .map_err(|error| match error {
                super::ComputerError::InUse => {
                    no_answer("another process is using this saved request")
                }
                error => invalid(error),
            })?;
        let record = match computer
            .vault
            .read_record::<Record>(&name, MAX_SAVED)
            .map_err(invalid)?
        {
            Some(record) if record.request == *request => record,
            Some(_) => return Err(invalid("this ID already has a different saved request")),
            None => {
                let record = Record {
                    request: request.clone(),
                };
                computer
                    .vault
                    .write_record(&name, &record, MAX_SAVED)
                    .map_err(invalid)?;
                record
            }
        };
        let attempted = computer
            .vault
            .read_record(&attempt(&name), 128)
            .map_err(invalid)?
            .unwrap_or(false);
        Ok(Saved(Some(SavedRequest {
            name,
            record,
            attempted,
            _guard: guard,
        })))
    }
}

impl Saved {
    pub fn previous_outcome(&self, error: Error) -> Error {
        if self.0.as_ref().is_some_and(|request| request.attempted) {
            return match error {
                Error::NotSent(Failure::Offline(cause)) => no_answer(format!(
                    "an earlier attempt may have arrived. Repeating it now could not reach the machine: {cause}"
                )),
                error @ (Error::NotSent(_) | Error::InvalidRequest(_)) => no_answer(format!(
                    "an earlier attempt may have arrived. The new attempt failed: {error}"
                )),
                Error::Refused(problem) => no_answer(format!(
                    "an earlier attempt may have arrived. The machine refused the new attempt: {problem}"
                )),
                error => error,
            };
        }
        error
    }

    pub fn sending(&self, computer: &Computer) -> Result<(), Error> {
        if let Some(request) = &self.0
            && !request.attempted
        {
            computer
                .vault
                .write_record(&attempt(&request.name), &true, 128)
                .map_err(invalid)?;
        }
        Ok(())
    }

    pub fn refused(&self, computer: &Computer) {
        if let Some(request) = &self.0
            && !request.attempted
        {
            // Keep the text, and keep any uncertainty from an earlier attempt.
            remove(computer, &attempt(&request.name));
        }
    }

    pub fn matches_reply(&self, reply: &Reply) -> bool {
        let Some(saved) = &self.0 else {
            return true;
        };
        match (&saved.record.request, reply) {
            (Request::Start(start), Reply::Session(info)) => info.id == start.id,
            (Request::AddJob(job), Reply::Job(info)) => info.job.id == job.id,
            (Request::RunJob { id, job }, Reply::Run(info)) => info.id == *id && info.job == *job,
            (Request::Say { .. } | Request::AddFile { .. }, Reply::Done) => true,
            _ => false,
        }
    }

    pub fn answered(&self, computer: &Computer, machine: &RemoteMachine) {
        if let Some(saved) = &self.0
            && !matches!(saved.record.request, Request::AddFile { .. })
            && forget(computer, &saved.name)
        {
            // A crash before this cleanup leaves the exact original ID saved.
            machine.clean_files(computer, &saved.record.request);
        }
    }
}

fn files(request: &Request) -> &[Id] {
    match request {
        Request::Start(start) => &start.files,
        Request::Say { files, .. } => files,
        _ => &[],
    }
}

fn attempt(name: &str) -> String {
    format!("{name}.sent")
}

fn forget(computer: &Computer, name: &str) -> bool {
    if remove(computer, name) {
        remove(computer, &attempt(name));
        return true;
    }
    false
}

fn remove(computer: &Computer, name: &str) -> bool {
    if fs::remove_file(computer.vault.folder.join(name)).is_ok()
        && let Ok(directory) = File::open(&computer.vault.folder)
    {
        return fsync(directory).is_ok();
    }
    false
}
