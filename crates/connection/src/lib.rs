//! Length-prefixed messages shared by the server, devices and machines.
//!
//! The four-byte big-endian length includes the kind byte. All integers on
//! the wire are big-endian. IDs are the 16 ASCII bytes of a core ID. A part
//! has a four-byte length followed by its bytes. Core objects travel as bytes.

//! Login is Challenge (version, 32 random bytes), Proof (version, signer,
//! signature), and Identity (role). A key for recovery gets the stranger role.
//! StartProof carries a 32-byte HMAC bound to the TLS login, signer and server key.
//! It grants access for one active approval. Ping, Pong and Begin have empty bodies.
//! After proving the code and sending Begin, use Start with a first change, or CatchUp with parts containing
//! links and RestoreChange with a final change. BeginStart takes one byte
//! (0 for first-start and 1 for new-start) and requires that approval mode.
//! The local terminal decides.
//!
//! A request gets Ok, Error (one problem byte), or Data. Wait for its reply
//! before sending another. News may arrive between a request and its reply.
//! Commands carry an entire core locked command. Ok gives a 16-byte route.
//! ForwardCommand, Answer, and ForwardAnswer put that route before locked bytes.
//! A route stays available when its machine reconnects. ForwardAnswer with
//! only the route means the route expired or the membership list ended it.
//! The server cannot promise the deadline of a command.
//! Bytes arriving on a slow frame also show that the other end is alive.
//!
//! Links takes a link number. Data contains a more flag, parts for the letter,
//! copy, and packed recovery-use records, then parts for the links. Only the
//! last page has private parts. Advance by the number of links read. An unknown
//! restore applicant with a proven start gets only the head number and hash from Links.
//! WordsState takes an offset; Data contains a more flag and raw ServerState bytes.
//! Recovery reads and LetIn also require a proven start.
//! Change, LetIn, Confirm, Envelope and Entry take their core encodings.
//! EntryBatch takes consecutive entries of one session and key, as parts.
//! Confirmations gives a Page of signed confirmations.
//!
//! PairWait takes only the slot ID and gets Ok when a connected device opens it
//! with TakeOffer. A waiting peer then sends Offer with the slot ID and sealed
//! bytes. TakeOffer returns those bytes or times out. If the server already has
//! this signer's offer, PairWait gives empty Data. PairWelcome puts the slot ID
//! before the sealed welcome. TakeWelcome takes the slot ID and gives the welcome.
//!
//! A machine's Inventory takes an optional session cursor. A device puts the
//! machine ID before that cursor. Each inventory row is a session ID, the last
//! entry number and key name, then the state number and key name. Missing
//! numbers and keys are zero. The machine also gets a first InventoryPage.
//! A device can append byte 1 to Inventory to append two parts to each row:
//! the locked state and its envelope. Either may be empty. SessionState
//! distinguishes a recorded deletion from a missing state.
//! Envelopes, Entries and SessionState name the machine and session. Envelopes
//! then takes an optional 24-byte key cursor, and Entries takes an entry number.
//! Both return Pages. SessionState returns the latest sealed state.
//! Delete takes one session ID; Forget takes a former machine and session ID.
//!
//! MembersChanged gives the head number and hash. CopyChanged gives the machine
//! and session to refresh. Presence gives the current list hash and the IDs of
//! connected devices and confirmed, connected machines. OnlineMachines gives the initial online machine IDs;
//! MachineChanged gives one machine ID and a byte for its new online status.

mod client;
pub mod door;
pub mod limits;
pub mod login;
mod news;
mod resolve;
pub mod tls;

use std::io;

use essorun_core::id::Id;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub use client::{Backoff, Client};
pub use news::News;
use tokio::time::{Instant, timeout, timeout_at};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    // Rustls errors and transport diagnostics can contain library URLs.
    #[error("The connection ended: {}", .0.kind())]
    Io(#[from] io::Error),
    #[error("The message does not fit the protocol.")]
    Invalid,
    #[error("The connection timed out.")]
    Timeout,
    #[error("Could not look up the server name {name}.")]
    Lookup { name: String },
    #[error(transparent)]
    KeysRequired(#[from] essorun_core::address::KeysRequired),
    #[error(
        "The server key does not match the saved server line. This could be an attack or a replaced key. Get the new line from the administrator's own terminal."
    )]
    ServerKeyMismatch,
    #[error(
        "The server refused this login. The server line may be old or a clock may be wrong. Get the line again with essorun-server address and check the date on both devices."
    )]
    LoginRefused,
    #[error("{}", .0.text())]
    LoginProblem(Problem),
    #[error("The server says this device was removed. Check the signed list on another device.")]
    RemovalNotice,
    #[error("The server did not reply in time. The outcome is not known.")]
    OutcomeUnknown,
    #[error("Too many places changed while waiting for the server.")]
    NewsFull,
    #[error("The three recovery words did not match.")]
    WrongWords,
    #[error("The server program is older than this client.")]
    OlderServer,
    #[error("The client program is older than this server.")]
    OlderClient,
}

impl Error {
    pub fn retryable_login(&self) -> bool {
        matches!(
            self,
            Self::Io(_)
                | Self::Timeout
                | Self::Lookup { .. }
                | Self::LoginRefused
                | Self::LoginProblem(Problem::Busy)
        )
    }
}

macro_rules! numbers {
    ($(#[$attr:meta])* $name:ident { $($item:ident = $value:literal),+ $(,)? }) => {
        $(#[$attr])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub enum $name { $($item = $value),+ }
        impl TryFrom<u8> for $name {
            type Error = Error;
            fn try_from(value: u8) -> Result<Self, Error> {
                match value {
                    $($value => Ok(Self::$item),)+
                    _ => Err(Error::Invalid),
                }
            }
        }
    };
}

numbers!(Kind {
    Challenge = 1, Proof = 2, Identity = 3, Ping = 4, Pong = 5,
    Ok = 6, Error = 7, Data = 8,
    Begin = 9, Start = 10, CatchUp = 11, RestoreChange = 12,
    Links = 13, WordsState = 14, LetIn = 15, Change = 16,
    Confirm = 17, Confirmations = 18,
    Offer = 19, TakeOffer = 20, PairWelcome = 21, TakeWelcome = 22,
    Command = 23, Answer = 24, ForwardCommand = 25, ForwardAnswer = 26,
    Envelope = 27, Entry = 28, Delete = 29, Forget = 30,
    Inventory = 31, Envelopes = 32, Entries = 33, SessionState = 34,
    MembersChanged = 35, CopyChanged = 36, MachineChanged = 37, InventoryPage = 38, OnlineMachines = 39,
    EntryBatch = 40, Presence = 41, BeginStart = 42, DoorKey = 43, CheckMachine = 44,
    StartProof = 45, PairWait = 46,
});

numbers!(Role {
    Unknown = 0, Device = 1, Machine = 2, Words = 3, LetIn = 4, Removed = 5,
});

numbers!(Problem {
    Forbidden = 1, Invalid = 2, Busy = 3, MachineOff = 4, ListChanged = 5,
    DiskFull = 6, Gap = 7, Missing = 8, Deleted = 9, Closed = 10,
    OlderServer = 11, OlderClient = 12, Storage = 13, OlderState = 14,
    MembershipFull = 15, PhoneRefreshLimit = 16, Removed = 17,
});

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Self::Forbidden => "This connection may not do that.",
            Self::Invalid => "The server refused the message.",
            Self::Busy => "The server is busy. Try again shortly.",
            Self::MachineOff => "The machine is off. The command was not sent.",
            Self::ListChanged => "The list of devices changed. Read it again.",
            Self::DiskFull => "The server disk is almost full. The copy is behind.",
            Self::Gap => "An earlier entry is missing.",
            Self::Missing => "The server does not have that.",
            Self::Deleted => "This copy was deleted.",
            Self::Closed => "The server is closed for restore.",
            Self::OlderServer => "The server program is older than this client.",
            Self::OlderClient => "The client program is older than this server.",
            Self::Storage => "The server could not save the change.",
            Self::OlderState => "The server already has a newer state.",
            Self::Removed => "The server says this device was removed.",
            Self::MembershipFull => {
                "The membership history is full. Make a new start from a computer."
            }
            Self::PhoneRefreshLimit => {
                "This phone has reached its daily limit for refreshing the list. Use a computer or try again later."
            }
        }
    }
}

impl Kind {
    fn body_limit(self) -> usize {
        use Kind::*;
        match self {
            Challenge => 34,
            Proof | CheckMachine => 98,
            Identity => 25,
            Error | BeginStart => 1,
            DoorKey => 24,
            Ping | Pong | Begin | Confirmations | Presence => 0,
            Ok | TakeOffer | TakeWelcome | PairWait | Delete => 16,
            StartProof => 32,
            Links | WordsState => 8,
            LetIn | Confirm | Envelope => limits::SMALL - 1,
            Offer | PairWelcome => limits::PAIR,
            Start | CatchUp | RestoreChange | Change => limits::CHANGE - 1,
            Data => limits::DATA - 1,
            Command | Answer | ForwardCommand | ForwardAnswer => limits::COMMAND - 1,
            Entry => limits::ENTRY,
            Forget | SessionState | CopyChanged => 32,
            Inventory => 33,
            Entries => 40,
            Envelopes => 56,
            MembersChanged => 40,
            MachineChanged => 17,
            InventoryPage | EntryBatch => limits::PAGE,
            OnlineMachines => limits::SMALL,
        }
    }

    pub fn is_reply(self) -> bool {
        matches!(self, Self::Ok | Self::Error | Self::Data)
    }

    pub fn is_news(self) -> bool {
        matches!(
            self,
            Self::ForwardCommand
                | Self::ForwardAnswer
                | Self::MembersChanged
                | Self::CopyChanged
                | Self::MachineChanged
                | Self::InventoryPage
                | Self::OnlineMachines
                | Self::DoorKey
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub enum State {
    Small,
    Setup,
    Member,
}

impl State {
    fn limit(self) -> usize {
        match self {
            Self::Small => limits::SMALL,
            Self::Setup => limits::DATA,
            Self::Member => limits::COMMAND,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Frame")
            .field("kind", &self.kind)
            .field("bytes", &self.body.len())
            .finish()
    }
}

impl Frame {
    pub fn new(kind: Kind, body: Vec<u8>) -> Self {
        Self { kind, body }
    }

    pub fn empty(kind: Kind) -> Self {
        Self::new(kind, Vec::new())
    }

    pub fn problem(problem: Problem) -> Self {
        Self::new(Kind::Error, vec![problem as u8])
    }

    pub fn wire_len(&self) -> usize {
        5 + self.body.len()
    }
}

/// Keeps partial reads across cancellation. Discard the stream after an error.
pub struct Reader<R> {
    stream: R,
    header: [u8; 5],
    header_read: usize,
    body: Vec<u8>,
    body_read: usize,
    progress: Instant,
    frame_timeout: bool,
    frame_started: Option<Instant>,
}

impl<R: AsyncRead + Unpin> Reader<R> {
    pub fn new(stream: R) -> Self {
        Self {
            stream,
            header: [0; 5],
            header_read: 0,
            body: Vec::new(),
            body_read: 0,
            progress: Instant::now(),
            frame_timeout: false,
            frame_started: None,
        }
    }

    /// Bound a started frame as well as gaps between its bytes.
    pub fn with_frame_timeout(stream: R) -> Self {
        Self {
            frame_timeout: true,
            ..Self::new(stream)
        }
    }

    pub async fn read(&mut self, state: State) -> Result<Frame, Error> {
        self.read_before(state, None).await
    }

    async fn read_before(
        &mut self,
        state: State,
        reply_by: Option<Instant>,
    ) -> Result<Frame, Error> {
        let (kind, body_size) = self.read_header(state, reply_by).await?;
        if self.body.len() != body_size {
            self.body = vec![0; body_size];
        }
        let frame_by = self.body_deadline(body_size);
        fill(
            &mut self.stream,
            &mut self.body,
            &mut self.body_read,
            &mut self.progress,
            limits::PROGRESS,
            // A body that moves may take longer than the wait for a reply.
            None,
            frame_by,
        )
        .await?;
        let body = std::mem::take(&mut self.body);
        Ok(self.finish(kind, body))
    }

    /// Reserve room after validating the header and before allocating the body.
    /// Discard this reader if the read is cancelled or fails.
    pub async fn read_guarded<P>(
        &mut self,
        state: State,
        cap: std::time::Duration,
        reserve: impl AsyncFnOnce(usize) -> Result<Option<P>, Error>,
    ) -> Result<(Frame, Option<P>), Error> {
        let (kind, body_size) = self.read_header(state, None).await?;
        let permit = reserve(body_size).await?;
        let frame_by = if permit.is_some() {
            // Time waiting for room does not count as a gap between body bytes.
            self.progress = Instant::now();
            let size_time = Self::body_time(body_size);
            Some(self.progress + cap.min(size_time))
        } else {
            self.body_deadline(body_size)
        };
        // Keep the body in this future so cancellation releases it with the permit.
        let mut body = vec![0; body_size];
        fill(
            &mut self.stream,
            &mut body,
            &mut 0,
            &mut self.progress,
            limits::PROGRESS,
            None,
            frame_by,
        )
        .await?;
        Ok((self.finish(kind, body), permit))
    }

    async fn read_header(
        &mut self,
        state: State,
        reply_by: Option<Instant>,
    ) -> Result<(Kind, usize), Error> {
        if self.frame_timeout && self.header_read == 0 {
            fill(
                &mut self.stream,
                &mut self.header[..1],
                &mut self.header_read,
                &mut self.progress,
                limits::IDLE,
                reply_by,
                None,
            )
            .await?;
            self.frame_started = Some(self.progress);
        }
        let header_by = self.frame_started.map(|start| start + limits::PROGRESS);
        fill(
            &mut self.stream,
            &mut self.header[..4],
            &mut self.header_read,
            &mut self.progress,
            limits::IDLE,
            reply_by,
            header_by,
        )
        .await?;
        let size = u32::from_be_bytes(self.header[..4].try_into().unwrap()) as usize;
        if size == 0 || size > state.limit() {
            return Err(Error::Invalid);
        }
        fill(
            &mut self.stream,
            &mut self.header,
            &mut self.header_read,
            &mut self.progress,
            limits::PROGRESS,
            reply_by,
            header_by,
        )
        .await?;
        let kind = Kind::try_from(self.header[4])?;
        let body_size = size - 1;
        if body_size > kind.body_limit() {
            return Err(Error::Invalid);
        }
        Ok((kind, body_size))
    }

    fn body_time(body_size: usize) -> std::time::Duration {
        limits::frame_time(body_size + 1)
    }

    fn body_deadline(&self, body_size: usize) -> Option<Instant> {
        self.frame_started
            .map(|start| start + Self::body_time(body_size))
    }

    fn finish(&mut self, kind: Kind, body: Vec<u8>) -> Frame {
        self.header_read = 0;
        self.body_read = 0;
        self.frame_started = None;
        Frame::new(kind, body)
    }
}

async fn fill(
    stream: &mut (impl AsyncRead + Unpin),
    bytes: &mut [u8],
    used: &mut usize,
    progress: &mut Instant,
    first: std::time::Duration,
    reply_by: Option<Instant>,
    frame_by: Option<Instant>,
) -> Result<(), Error> {
    while *used < bytes.len() {
        let wait = if *used == 0 { first } else { limits::PROGRESS };
        let step = *progress + wait;
        let step = frame_by.map_or(step, |frame| step.min(frame));
        let deadline = reply_by.map_or(step, |reply| step.min(reply));
        if reply_by == Some(deadline) && Instant::now() >= deadline {
            return Err(Error::OutcomeUnknown);
        }
        if frame_by == Some(deadline) && Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        let n = timeout_at(deadline, stream.read(&mut bytes[*used..]))
            .await
            .map_err(|_| {
                if reply_by == Some(deadline) {
                    Error::OutcomeUnknown
                } else {
                    Error::Timeout
                }
            })??;
        if n == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        *used += n;
        *progress = Instant::now();
    }
    Ok(())
}

pub async fn write(stream: &mut (impl AsyncWrite + Unpin), frame: &Frame) -> Result<(), Error> {
    if frame.body.len() > frame.kind.body_limit() {
        return Err(Error::Invalid);
    }
    let mut header = [0; 5];
    header[..4].copy_from_slice(&((frame.body.len() + 1) as u32).to_be_bytes());
    header[4] = frame.kind as u8;
    write_part(stream, &header, &mut 0).await?;
    write_part(stream, &frame.body, &mut 0).await
}

async fn write_part(
    stream: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
    used: &mut usize,
) -> Result<(), Error> {
    while *used < bytes.len() {
        let count = timeout(limits::PROGRESS, stream.write(&bytes[*used..]))
            .await
            .map_err(|_| Error::Timeout)??;
        if count == 0 {
            return Err(io::Error::from(io::ErrorKind::WriteZero).into());
        }
        *used += count;
    }
    timeout(limits::PROGRESS, stream.flush())
        .await
        .map_err(|_| Error::Timeout)??;
    Ok(())
}

/// Reads fields from an already bounded body without copying them.
pub struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn take(&mut self, size: usize) -> Result<&'a [u8], Error> {
        let (field, rest) = self.0.split_at_checked(size).ok_or(Error::Invalid)?;
        self.0 = rest;
        Ok(field)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        Ok(self.take(N)?.try_into().unwrap())
    }

    pub fn number(&mut self) -> Result<u64, Error> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    pub fn id(&mut self) -> Result<Id, Error> {
        let text = std::str::from_utf8(self.take(16)?).map_err(|_| Error::Invalid)?;
        Id::try_from(text.to_owned()).map_err(|_| Error::Invalid)
    }

    pub fn part(&mut self) -> Result<&'a [u8], Error> {
        let size = u32::from_be_bytes(self.array()?) as usize;
        self.take(size)
    }

    pub fn rest(&self) -> &'a [u8] {
        self.0
    }

    pub fn end(&self) -> Result<(), Error> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::Invalid)
        }
    }
}

pub fn put_part(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// Pages use one more-page byte, followed by length-prefixed rows.
pub struct Page<'a> {
    pub more: bool,
    rows: Fields<'a>,
}

impl<'a> Page<'a> {
    pub fn read(bytes: &'a [u8]) -> Result<Self, Error> {
        let mut rows = Fields::new(bytes);
        let more = match rows.array()? {
            [0] => false,
            [1] => true,
            _ => return Err(Error::Invalid),
        };
        Ok(Self { more, rows })
    }

    pub fn next_row(&mut self) -> Result<Option<&'a [u8]>, Error> {
        if self.rows.rest().is_empty() {
            Ok(None)
        } else {
            self.rows.part().map(Some)
        }
    }
}

impl From<Error> for Problem {
    fn from(_: Error) -> Self {
        Self::Invalid
    }
}
