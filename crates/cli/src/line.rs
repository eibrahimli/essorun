//! The line to the daemon on this machine.

use std::{io::ErrorKind, path::PathBuf, time::Duration};

use essorun_client::{Error, Failure};
use essorun_core::{
    api::{LocalRequest, Problem, Reply, Request},
    id::Id,
};
use tokio::time::sleep;

/// What went wrong, in words for the user.
#[derive(Debug, thiserror::Error)]
pub enum Trouble {
    #[error(
        "Essorun is not running in the background on this machine. Start it with \
         \"essorun daemon start\". If you never set it up, run \"essorun daemon install\" first"
    )]
    NotRunning,
    #[error(
        "the line to Essorun ended before it answered. Look at \"essorun list\" before you try it \
         again"
    )]
    Ended,
    #[error(
        "the line to Essorun ended before it answered, so it may have been done. Look at \
         \"essorun jobs\" before you try it again"
    )]
    JobMayBeDone,
    /// `repeat` is the command that sends it again, with the same id.
    #[error(
        "the line to Essorun ended before it answered, so your message may have arrived. Look at \
         \"essorun list\" before you try it again. This repeats it, and it still arrives only once: \
         {repeat}"
    )]
    MayHaveArrived { repeat: String },
    #[error("{0}")]
    Problem(#[from] Problem),
    #[error(transparent)]
    Computer(#[from] essorun_client::computer::Error),
    #[error("{0}")]
    Text(String),
}

impl Trouble {
    pub fn text(text: impl ToString) -> Self {
        Self::Text(text.to_string())
    }
}

pub type Result<T, E = Trouble> = std::result::Result<T, E>;

/// Tries for a request that was cut off, for example by a restart.
const TRIES: u32 = 20;
const BETWEEN: Duration = Duration::from_millis(250);

/// Where the daemon keeps its files. It looks in the same place.
pub fn base_folder() -> Result<PathBuf> {
    essorun_client::base_folder().map_err(Trouble::text)
}

pub struct Line(essorun_client::Line);

impl Line {
    pub fn find() -> Result<Self> {
        essorun_client::Line::find()
            .map(Self)
            .map_err(Trouble::text)
    }

    /// Asks the daemon. A [`Problem`] is an error.
    pub async fn ask(&self, request: &Request) -> Result<Reply> {
        let mut answer = self.ask_once(request).await;
        // The CLI keeps its retry policy for requests it knows how to repeat.
        let Some(trouble) = when_cut_off(request) else {
            return answer;
        };
        let mut tries = 0;
        while tries < TRIES && matches!(answer, Err(Trouble::Ended))
            || (1..TRIES).contains(&tries) && matches!(answer, Err(Trouble::NotRunning))
        {
            tries += 1;
            sleep(BETWEEN).await;
            answer = self.ask_once(request).await;
        }
        match answer {
            // The first try may have done its work, although nobody answers now.
            Err(Trouble::Ended | Trouble::NotRunning) if tries > 0 => Err(trouble),
            answer => answer,
        }
    }

    pub async fn local(&self, request: &LocalRequest) -> Result<Reply> {
        self.0.local(request).await.map_err(trouble)
    }

    async fn ask_once(&self, request: &Request) -> Result<Reply> {
        match self.0.ask(request).await {
            Err(Error::Uncertain(Failure::NoAnswer(error)))
                if error.kind() == ErrorKind::TimedOut =>
            {
                Err(when_cut_off(request).unwrap_or(Trouble::Ended))
            }
            answer => answer.map_err(trouble),
        }
    }

    /// The history after the entry `after`, and then everything new.
    pub async fn follow(&self, session: &Id, after: u64) -> Result<Follow> {
        self.0
            .follow(session, after)
            .await
            .map(Follow)
            .map_err(trouble)
    }
}

pub struct Follow(essorun_client::Follow);

impl Follow {
    /// `None` means that the daemon has ended the line.
    pub async fn next(&mut self) -> Result<Option<Reply>> {
        match self.0.next().await {
            Some(Ok(batch)) => Ok(Some(Reply::History {
                session: batch.session,
                entries: batch.entries,
            })),
            Some(Err(Failure::NoAnswer(_))) | None => Ok(None),
            Some(Err(failure)) => Err(stream_trouble(failure)),
        }
    }
}

/// What the user hears when nobody answers a request that can be repeated: the
/// daemon knows its id, so the work is done only once.
fn when_cut_off(request: &Request) -> Option<Trouble> {
    let repeat = match request {
        Request::AddFile { .. } => {
            return Some(Trouble::text(
                "the upload was cut off. Try the message again with the same files",
            ));
        }
        Request::Say {
            id, session, files, ..
        } => {
            let hint = attachment_hint(files);
            format!(
                "essorun say {} --repeat {id} \"...\"{hint}",
                session.short()
            )
        }
        Request::Start(new) => {
            let hint = attachment_hint(&new.files);
            format!(
                "essorun start --project {} --agent {} --repeat {} \"...\"{hint}",
                new.project, new.agent, new.id
            )
        }
        Request::AddJob(_)
        | Request::RunJob { .. }
        | Request::PauseJob { .. }
        | Request::RemoveJob { .. } => return Some(Trouble::JobMayBeDone),
        _ => return None,
    };
    Some(Trouble::MayHaveArrived { repeat })
}

fn attachment_hint(files: &[Id]) -> &'static str {
    if files.is_empty() {
        ""
    } else {
        " (add the same --file arguments)"
    }
}

fn trouble(error: Error) -> Trouble {
    match error {
        Error::Refused(problem) => problem.into(),
        Error::InvalidRequest(error) => Trouble::text(error),
        Error::NotSent(failure) | Error::Uncertain(failure) => stream_trouble(failure),
    }
}

fn stream_trouble(failure: Failure) -> Trouble {
    match failure {
        Failure::Refused(problem) => problem.into(),
        Failure::Offline(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            Trouble::NotRunning
        }
        Failure::Offline(error) => Trouble::text(format!(
            "Essorun cannot be reached on this machine: {error}"
        )),
        Failure::NoAnswer(_) => Trouble::Ended,
        Failure::UnexpectedReply => Trouble::text(
            "this version of \"essorun\" does not understand the daemon. Both must have the same \
             version",
        ),
    }
}
