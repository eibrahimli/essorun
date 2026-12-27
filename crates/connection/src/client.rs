use std::{collections::VecDeque, net::SocketAddr, time::Duration};

use essorun_core::{keys::SigningKey, members::Change, recovery::RecoveryKey};
use tokio::{
    io::AsyncWriteExt,
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    time::{Instant, sleep, sleep_until, timeout},
};

use crate::{Error, Fields, Frame, Kind, Reader, Role, State, limits, login, write};

/// One connection. Drive `receive` while idle to answer heartbeats and get news.
/// When a request is interrupted, reconnect and check its outcome before retrying.
pub struct Client {
    read: Reader<OwnedReadHalf>,
    write: OwnedWriteHalf,
    role: Role,
    state: State,
    last_read: Instant,
    last_write: Instant,
    waiting: bool,
    heartbeat: Option<([u8; 5], usize)>,
    news: VecDeque<Frame>,
    news_bytes: usize,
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
            last_read: Instant::now(),
            last_write: Instant::now(),
            waiting: false,
            heartbeat: None,
            news: VecDeque::new(),
            news_bytes: 0,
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

    async fn send(&mut self, frame: &Frame) -> Result<(), Error> {
        timeout(limits::WRITE, write(&mut self.write, frame))
            .await
            .map_err(|_| Error::Timeout)??;
        self.last_write = Instant::now();
        Ok(())
    }

    async fn flush_heartbeat(&mut self) -> Result<(), Error> {
        if let Some((header, used)) = self.heartbeat.as_mut() {
            timeout(limits::WRITE, async {
                while *used < header.len() {
                    let written = self.write.write(&header[*used..]).await?;
                    if written == 0 {
                        return Err(std::io::ErrorKind::WriteZero.into());
                    }
                    *used += written;
                }
                Ok::<_, std::io::Error>(())
            })
            .await
            .map_err(|_| Error::Timeout)??;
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
                _ = sleep_until(self.last_read + limits::IDLE) => return Err(Error::Timeout),
                _ = sleep_until(self.last_write + limits::HEARTBEAT) => {
                    self.heartbeat(Kind::Ping);
                    continue;
                }
            };
            self.last_read = Instant::now();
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
        if let Some(frame) = self.news.pop_front() {
            self.news_bytes -= frame.wire_len();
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
        self.send(&frame).await?;
        let duration = match frame.kind {
            Kind::Start | Kind::RestoreChange => limits::APPROVAL,
            _ => limits::IDLE,
        };
        let reply = timeout(duration, self.reply())
            .await
            .map_err(|_| Error::Timeout)??;
        self.waiting = false;
        if frame.kind == Kind::Begin && reply.kind == Kind::Ok && matches!(self.state, State::Small)
        {
            self.state = State::Setup;
        }
        Ok(reply)
    }

    async fn reply(&mut self) -> Result<Frame, Error> {
        loop {
            let frame = self.incoming().await?;
            if frame.kind.is_reply() {
                return Ok(frame);
            }
            if !frame.kind.is_news()
                || self.news.len() == limits::CLIENT_NEWS
                || self.news_bytes + frame.wire_len() > limits::CLIENT_WAITING
            {
                return Err(Error::Invalid);
            }
            self.news_bytes += frame.wire_len();
            self.news.push_back(frame);
        }
    }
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
