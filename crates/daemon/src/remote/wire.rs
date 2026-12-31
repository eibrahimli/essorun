use essorun_connection::{Client, Error as WireError, Fields, Frame, Kind, Problem};
use essorun_core::{Refused, members::ServerView};
use essorun_store::Error as StoreError;
use tokio::sync::Notify;

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    Lock(#[from] essorun_core::CannotLock),
    #[error("{}", .0.text())]
    Server(Problem),
    #[error("{0}")]
    Text(&'static str),
    #[error("The server move is ready.")]
    MoveReady,
}

impl Error {
    /// The same can work a little later.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Server(problem) => {
                matches!(
                    problem,
                    Problem::DiskFull | Problem::Busy | Problem::Storage
                )
            }
            Self::Store(error) => error.is_temporary(),
            _ => false,
        }
    }

    /// Nothing else can work on this connection either.
    pub fn ends_connection(&self) -> bool {
        match self {
            Self::Wire(_) | Self::MoveReady => true,
            Self::Server(problem) => matches!(
                problem,
                Problem::Closed
                    | Problem::Forbidden
                    | Problem::ListChanged
                    | Problem::OlderServer
                    | Problem::OlderClient
            ),
            _ => false,
        }
    }
}

pub(super) async fn ask(client: &mut Client, frame: Frame, want: Kind) -> Result<Vec<u8>, Error> {
    let reply = client.ask(frame).await?;
    match (reply.kind, reply.body.as_slice()) {
        (Kind::Error, [problem]) => Err(Error::Server(Problem::try_from(*problem)?)),
        (kind, _) if kind == want => Ok(reply.body),
        _ => Err(WireError::Invalid.into()),
    }
}

pub(super) struct Peer<'a> {
    pub client: &'a mut Client,
    move_ready: Option<&'a Notify>,
}

impl<'a> Peer<'a> {
    pub fn new(client: &'a mut Client, move_ready: Option<&'a Notify>) -> Self {
        Self { client, move_ready }
    }

    pub async fn ask(&mut self, frame: Frame, want: Kind) -> Result<Vec<u8>, Error> {
        let answer = ask(self.client, frame, want);
        if let Some(move_ready) = self.move_ready {
            // End the wire request as if the socket broke. The caller still
            // finishes its local work and drains commands before moving.
            tokio::select! {
                biased;
                _ = move_ready.notified() => Err(Error::MoveReady),
                result = answer => result,
            }
        } else {
            answer.await
        }
    }
}

pub(super) struct Links(Vec<Vec<u8>>);

const LINK_BYTES: usize = essorun_connection::limits::MEMBERSHIP_READ_BYTES;
const LINK_COUNT: usize = essorun_connection::limits::MEMBERSHIP_READ_LINKS;
const TOO_MANY_LINKS: &str =
    "The server sent too much membership history. The connection was closed.";

impl Links {
    pub fn view(&self) -> ServerView<'_> {
        ServerView {
            links: self.0.iter().map(Vec::as_slice).collect(),
            ..Default::default()
        }
    }

    pub async fn read(peer: &mut Peer<'_>, mut after: u64) -> Result<Self, Error> {
        let mut links = Vec::new();
        let mut left = LINK_BYTES;
        loop {
            let bytes = peer
                .ask(
                    Frame::new(Kind::Links, after.to_be_bytes().into()),
                    Kind::Data,
                )
                .await?;
            left = left
                .checked_sub(bytes.len())
                .ok_or(Error::Text(TOO_MANY_LINKS))?;
            let mut fields = Fields::new(&bytes);
            let more = match fields.array::<1>()? {
                [0] => false,
                [1] => true,
                _ => return Err(WireError::Invalid.into()),
            };
            for _ in 0..3 {
                fields.part()?;
            }
            let mut count = 0;
            while !fields.rest().is_empty() {
                let link = fields.part()?;
                if link.is_empty() {
                    return Err(WireError::Invalid.into());
                }
                if links.len() == LINK_COUNT {
                    return Err(Error::Text(TOO_MANY_LINKS));
                }
                links.push(link.to_vec());
                count += 1;
            }
            if count == 0 {
                return Err(WireError::Invalid.into());
            }
            if !more {
                return Ok(Self(links));
            }
            after = after.checked_add(count).ok_or(WireError::Invalid)?;
        }
    }
}
