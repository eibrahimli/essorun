use std::{collections::VecDeque, net::SocketAddr, time::Duration};

use essorun_core::{keys::SigningKey, members::Change, recovery::RecoveryKey};
use tokio::{
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    time::{Instant, sleep, sleep_until, timeout},
};

use crate::{
    Error, Fields, Frame, Kind, News, Reader, Role, State, limits, login, write, write_part,
};

/// One connection. Drive `receive` while idle to answer heartbeats and get news.
/// When a request is interrupted, reconnect and check its outcome before retrying.
pub struct Client {
    read: Reader<OwnedReadHalf>,
    write: OwnedWriteHalf,
    role: Role,
    state: State,
    last_write: Instant,
    waiting: bool,
    heartbeat: Option<([u8; 5], usize)>,
    news: News,
    reliable: VecDeque<Frame>,
    reliable_bytes: usize,
}

impl Client {
    pub async fn connect(address: SocketAddr, key: &SigningKey) -> Result<Self, Error> {
        timeout(limits::LOGIN, async {
            let stream = TcpStream::connect(address).await?;
            Self::login(stream, address, key).await
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    /// Authenticate on an open stream. Use the configured server endpoint as
    /// the called address, including when a relay carries the TCP connection.
    pub async fn authenticate(
        stream: TcpStream,
        address: SocketAddr,
        key: &SigningKey,
    ) -> Result<Self, Error> {
        timeout(limits::LOGIN, Self::login(stream, address, key))
            .await
            .map_err(|_| Error::Timeout)?
    }

    async fn login(
        stream: TcpStream,
        address: SocketAddr,
        key: &SigningKey,
    ) -> Result<Self, Error> {
        stream.set_nodelay(true)?;
        let (read, mut send) = stream.into_split();
        let mut read = Reader::new(read);
        let challenge = read.read(State::Small).await?;
        if challenge.kind != Kind::Challenge {
            return Err(Error::Invalid);
        }
        let mut fields = Fields::new(&challenge.body);
        let version = u16::from_be_bytes(fields.array()?);
        login::check_version(version)?;
        let random = fields.array()?;
        fields.end()?;
        let mut proof = version.to_be_bytes().to_vec();
        proof.extend_from_slice(&login::prove(key, &random, version, address));
        write(&mut send, &Frame::new(Kind::Proof, proof)).await?;
        let reply = read.read(State::Small).await?;
        let role = match (reply.kind, reply.body.as_slice()) {
            (Kind::Identity, [role]) => Role::try_from(*role)?,
            _ => return Err(Error::Invalid),
        };
        Ok(Self {
            read,
            write: send,
            role,
            state: match role {
                Role::Unknown => State::Small,
                Role::Machine | Role::Device => State::Member,
                Role::Words | Role::LetIn | Role::Removed => State::Setup,
            },
            last_write: Instant::now(),
            waiting: false,
            heartbeat: None,
            news: News::default(),
            reliable: VecDeque::new(),
            reliable_bytes: 0,
        })
    }

    /// Retry the connection only. A request is never saved here or replayed.
    pub async fn connect_retry(
        address: SocketAddr,
        key: &SigningKey,
        mut retries: usize,
    ) -> Result<Self, Error> {
        let mut backoff = Backoff::default();
        loop {
            match Self::connect(address, key).await {
                Err(Error::Io(_) | Error::Timeout) if retries > 0 => {
                    retries -= 1;
                    sleep(backoff.next_delay()).await;
                }
                result => return result,
            }
        }
    }

    pub fn role(&self) -> Role {
        self.role
    }

    async fn flush_heartbeat(&mut self) -> Result<(), Error> {
        if let Some((header, used)) = self.heartbeat.as_mut() {
            write_part(&mut self.write, header, used).await?;
            self.heartbeat = None;
            self.last_write = Instant::now();
        }
        Ok(())
    }

    fn heartbeat(&mut self, kind: Kind) {
        self.heartbeat = Some(([0, 0, 0, 1, kind as u8], 0));
    }

    async fn incoming(&mut self) -> Result<Frame, Error> {
        loop {
            self.flush_heartbeat().await?;
            let frame = tokio::select! {
                frame = self.read.read(self.state) => frame?,
                _ = sleep_until(self.last_write + limits::HEARTBEAT) => {
                    self.heartbeat(Kind::Ping);
                    continue;
                }
            };
            match frame.kind {
                Kind::Ping => self.heartbeat(Kind::Pong),
                Kind::Pong => {}
                _ => return Ok(frame),
            }
        }
    }

    pub async fn receive(&mut self) -> Result<Frame, Error> {
        if self.waiting {
            return Err(Error::Invalid);
        }
        if let Some(frame) = self.reliable.pop_front() {
            self.reliable_bytes -= frame.wire_len();
            return Ok(frame);
        }
        if let Some(frame) = self.news.take() {
            return Ok(frame);
        }
        let frame = self.incoming().await?;
        if !frame.kind.is_news() {
            return Err(Error::Invalid);
        }
        Ok(frame)
    }

    /// Send a first link after checking the three recovery words locally.
    pub async fn start(
        &mut self,
        change: &Change,
        words: &RecoveryKey,
        check: &login::WordCheck,
        answers: [&str; 3],
    ) -> Result<Frame, Error> {
        if !check.matches(words, answers) {
            return Err(Error::WrongWords);
        }
        self.ask(Frame::new(Kind::Start, change.to_bytes())).await
    }

    pub async fn ask(&mut self, frame: Frame) -> Result<Frame, Error> {
        if self.waiting {
            return Err(Error::Invalid);
        }
        self.waiting = true;
        self.flush_heartbeat().await?;
        let reply = match self.send_while_reading(&frame).await? {
            Some(reply) => reply,
            None => self.reply().await?,
        };
        self.waiting = false;
        if frame.kind == Kind::Begin && reply.kind == Kind::Ok && matches!(self.state, State::Small)
        {
            self.state = State::Setup;
        }
        Ok(reply)
    }

    async fn send_while_reading(&mut self, frame: &Frame) -> Result<Option<Frame>, Error> {
        let send = write(&mut self.write, frame);
        tokio::pin!(send);
        let mut reply = None;
        loop {
            let frame = tokio::select! {
                sent = &mut send => { sent?; break; }
                frame = self.read.read(self.state) => frame?,
            };
            match frame.kind {
                Kind::Ping => self.heartbeat = Some(([0, 0, 0, 1, Kind::Pong as u8], 0)),
                Kind::Pong => {}
                _ if frame.kind.is_reply() && reply.is_none() => reply = Some(frame),
                _ => remember(
                    &mut self.news,
                    &mut self.reliable,
                    &mut self.reliable_bytes,
                    frame,
                )?,
            }
        }
        self.last_write = Instant::now();
        Ok(reply)
    }

    async fn reply(&mut self) -> Result<Frame, Error> {
        loop {
            let frame = self.incoming().await?;
            if frame.kind.is_reply() {
                return Ok(frame);
            }
            remember(
                &mut self.news,
                &mut self.reliable,
                &mut self.reliable_bytes,
                frame,
            )?;
        }
    }
}

fn remember(
    news: &mut News,
    reliable: &mut VecDeque<Frame>,
    bytes: &mut usize,
    frame: Frame,
) -> Result<(), Error> {
    if !frame.kind.is_news() {
        return Err(Error::Invalid);
    }
    if let Some(frame) = news.mark(frame)? {
        if reliable.len() == limits::CLIENT_NEWS
            || *bytes + frame.wire_len() > limits::CLIENT_WAITING
        {
            return Err(Error::Invalid);
        }
        *bytes += frame.wire_len();
        reliable.push_back(frame);
    }
    Ok(())
}

pub struct Backoff(Duration);

impl Default for Backoff {
    fn default() -> Self {
        Self(limits::RETRY_FIRST)
    }
}

impl Backoff {
    pub fn next_delay(&mut self) -> Duration {
        let interval = self.0;
        self.0 = (self.0 * 2).min(limits::RETRY_LAST);
        let mut random = [0; 1];
        let _ = getrandom::fill(&mut random);
        let jitter = interval * u32::from(random[0]) / 1024;
        if interval == limits::RETRY_LAST {
            interval - jitter
        } else {
            (interval + jitter).min(limits::RETRY_LAST)
        }
    }
}
