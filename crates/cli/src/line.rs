//! The line to the daemon on this machine.

use std::{io::ErrorKind, path::PathBuf, time::Duration};

use essorun_core::{
    api::{LocalRequest, Problem, Reply, Request},
    id::Id,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::sleep,
};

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
    if let Some(folder) = std::env::var_os("ESSORUN_FOLDER") {
        return Ok(folder.into());
    }
    let home = std::env::home_dir().ok_or_else(|| Trouble::text("there is no home folder"))?;
    Ok(home.join(if cfg!(target_os = "macos") {
        "Library/Application Support/Essorun"
    } else {
        ".local/share/essorun"
    }))
}

pub struct Line {
    socket: PathBuf,
}

impl Line {
    pub fn find() -> Result<Self> {
        let socket = base_folder()?.join("private/daemon.sock");
        Ok(Self { socket })
    }

    async fn connect(&self) -> Result<BufReader<UnixStream>> {
        match UnixStream::connect(&self.socket).await {
            Ok(stream) => Ok(BufReader::new(stream)),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused
                ) =>
            {
                Err(Trouble::NotRunning)
            }
            Err(error) => Err(Trouble::text(format!(
                "Essorun cannot be reached on this machine: {error}"
            ))),
        }
    }

    /// Asks the daemon. A [`Problem`] is an error.
    pub async fn ask(&self, request: &Request) -> Result<Reply> {
        let mut answer = self.ask_once(request).await;
        // Without an id, asking again could do something twice.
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
        self.ask_once(request).await
    }

    async fn ask_once(&self, request: &impl serde::Serialize) -> Result<Reply> {
        let mut stream = self.connect().await?;
        send(&mut stream, request).await?;
        match receive(&mut stream).await? {
            Some(reply) => Ok(reply),
            None => Err(Trouble::Ended),
        }
    }

    /// The history after the entry `after`, and then everything new.
    pub async fn follow(&self, session: &Id, after: u64) -> Result<Follow> {
        let mut stream = self.connect().await?;
        let session = session.clone();
        send(&mut stream, &Request::Follow { session, after }).await?;
        Ok(Follow {
            stream,
            started: Vec::new(),
        })
    }
}

pub struct Follow {
    stream: BufReader<UnixStream>,
    /// The part of a line that is already here. It is kept when somebody stops
    /// waiting for the rest.
    started: Vec<u8>,
}

impl Follow {
    /// `None` means that the daemon has ended the line.
    pub async fn next(&mut self) -> Result<Option<Reply>> {
        let read = self.stream.read_until(b'\n', &mut self.started).await;
        let line = std::mem::take(&mut self.started);
        understand(read, &line)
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

async fn send(stream: &mut BufReader<UnixStream>, request: &impl serde::Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(request).map_err(Trouble::text)?;
    line.push(b'\n');
    let sent = stream.get_mut().write_all(&line).await;
    sent.map_err(|_| Trouble::Ended)
}

async fn receive(stream: &mut BufReader<UnixStream>) -> Result<Option<Reply>> {
    let mut line = Vec::new();
    let read = stream.read_until(b'\n', &mut line).await;
    understand(read, &line)
}

fn understand(read: std::io::Result<usize>, line: &[u8]) -> Result<Option<Reply>> {
    if read.is_err() || line.last() != Some(&b'\n') {
        return Ok(None);
    }
    match serde_json::from_slice(line) {
        Ok(Reply::Problem(problem)) => Err(problem.into()),
        Ok(reply) => Ok(Some(reply)),
        Err(_) => Err(Trouble::text(
            "this version of \"essorun\" does not understand the daemon. Both must have the same \
             version",
        )),
    }
}
