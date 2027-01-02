use std::{
    collections::{HashSet, VecDeque},
    io,
    net::SocketAddr,
    time::Duration,
};

use essorun_core::{
    address::{DoorKey, ServerAddress, ServerKey},
    keys::SigningKey,
    members::Change,
    pairing::StartCode,
    recovery::RecoveryKey,
};
use tokio::{
    io::{ReadHalf, WriteHalf, split},
    net::TcpStream,
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};

use crate::{
    Error, Fields, Frame, Kind, News, Problem, Reader, Role, State, door::DoorUpdate, limits,
    login, resolve::resolve, tls, write, write_part,
};

#[cfg(test)]
mod tests;

// Let the system resolver try a second DNS server after five seconds. The
// connection and the login still fit inside the ten-second total.
const LOOKUP_TIME: Duration = Duration::from_secs(6);
// Give untried numbers a short TCP try first. A timed-out dial gets another
// turn with more time. Keep a separate login deadline for the server's pause
// and to move on from a silent peer. The final attempt gets all remaining time.
const TCP_TRY_TIME: Duration = Duration::from_secs(1);
const EARLY_TRY_TIME: Duration = Duration::from_secs(4);

// Addresses that answer late in a test, and the error they then give.
#[cfg(test)]
tokio::task_local! { static TEST_TCP: Vec<(SocketAddr, Duration, Option<io::ErrorKind>)>; }

/// One connection. Drive `receive` while idle to answer heartbeats and get news.
/// When a request is interrupted, reconnect and check its outcome before retrying.
pub struct Client {
    read: Option<Reader<ReadHalf<tls::ClientStream>>>,
    write: Option<WriteHalf<tls::ClientStream>>,
    role: Role,
    server_key: ServerKey,
    start_binding: login::StartBinding,
    door: Option<DoorUpdate>,
    door_changed: bool,
    state: State,
    last_write: Instant,
    waiting: bool,
    heartbeat: Option<([u8; 5], usize)>,
    news: News,
    reliable: VecDeque<Frame>,
    reliable_bytes: usize,
}

impl Client {
    pub async fn connect(
        address: impl Into<ServerAddress>,
        key: &SigningKey,
    ) -> Result<Self, Error> {
        Self::connect_with(&address.into(), key, None, resolve).await
    }

    /// The test proxy forwards to the configured endpoint and never changes the login proof.
    #[doc(hidden)]
    pub async fn connect_through(
        address: &ServerAddress,
        proxy: SocketAddr,
        key: &SigningKey,
    ) -> Result<Self, Error> {
        Self::connect_with(address, key, Some(proxy), resolve).await
    }

    async fn connect_with(
        address: &ServerAddress,
        key: &SigningKey,
        proxy: Option<SocketAddr>,
        lookup: impl AsyncFnOnce(&str, u16) -> io::Result<Vec<SocketAddr>>,
    ) -> Result<Self, Error> {
        Self::connect_with_proof(address, key, proxy, Kind::Proof, lookup).await
    }

    /// Signs in for a read-only list check without replacing the machine's live connection.
    pub async fn check_machine(
        address: &ServerAddress,
        key: &SigningKey,
        proxy: Option<SocketAddr>,
    ) -> Result<Self, Error> {
        Self::connect_with_proof(address, key, proxy, Kind::CheckMachine, resolve).await
    }

    async fn connect_with_proof(
        address: &ServerAddress,
        key: &SigningKey,
        proxy: Option<SocketAddr>,
        proof_kind: Kind,
        lookup: impl AsyncFnOnce(&str, u16) -> io::Result<Vec<SocketAddr>>,
    ) -> Result<Self, Error> {
        let (pin, door) = address.require_keys()?;
        let deadline = Instant::now() + limits::LOGIN;
        if let Some(called) = address.socket() {
            let stream = timeout_at(deadline, connect_tcp(proxy.unwrap_or(called)))
                .await
                .map_err(|_| Error::Timeout)??;
            return Self::login_by(stream, (*pin, door), key, proof_kind, deadline).await;
        }
        let (host, port) = address
            .host_name()
            .expect("an endpoint is either a number or a name");
        let addresses = match timeout(LOOKUP_TIME, lookup(host, port)).await {
            Ok(Ok(addresses)) if !addresses.is_empty() => addresses,
            Ok(Err(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NetworkDown
                        | io::ErrorKind::NetworkUnreachable
                        | io::ErrorKind::HostUnreachable
                ) =>
            {
                return Err(error.into());
            }
            _ => {
                return Err(Error::Lookup {
                    name: host.to_owned(),
                });
            }
        };

        let ipv6_first = addresses[0].is_ipv6();
        let mut seen = HashSet::new();
        let (mut first, mut other): (VecDeque<_>, VecDeque<_>) = addresses
            .into_iter()
            .filter(|address| seen.insert(*address))
            .partition(|address| address.is_ipv6() == ipv6_first);
        let mut result = Error::Timeout;
        let mut silent = false;
        let mut retry = VecDeque::new();
        loop {
            let (called, fresh) =
                if let Some(called) = first.pop_front().or_else(|| other.pop_front()) {
                    std::mem::swap(&mut first, &mut other);
                    (called, true)
                } else if let Some(called) = retry.pop_front() {
                    (called, false)
                } else {
                    break;
                };
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let others = first.len() + other.len() + retry.len();
            let (connect_by, login_by) = if others == 0 {
                (deadline, deadline)
            } else {
                let candidates = u32::try_from(others + 1).unwrap_or(u32::MAX);
                let share = EARLY_TRY_TIME.min((deadline - now) / candidates);
                let tcp = if fresh {
                    TCP_TRY_TIME.min(share / 4)
                } else {
                    share / 2
                };
                (now + tcp, now + share)
            };
            let stream = match timeout_at(connect_by, connect_tcp(proxy.unwrap_or(called))).await {
                Ok(Ok(stream)) => stream,
                Ok(Err(error)) => {
                    if !address_unreachable(error.kind())
                        || !matches!(&result, Error::Io(prior) if prior.kind() == io::ErrorKind::ConnectionRefused)
                    {
                        result = error.into();
                    }
                    continue;
                }
                Err(_) => {
                    silent = true;
                    if fresh && others > 0 {
                        retry.push_back(called);
                    }
                    continue;
                }
            };
            match Self::login_by(stream, (*pin, door), key, proof_kind, login_by).await {
                Ok(client) => return Ok(client),
                Err(
                    error @ (Error::OlderClient
                    | Error::OlderServer
                    | Error::ServerKeyMismatch
                    | Error::LoginRefused
                    | Error::LoginProblem(_)
                    | Error::RemovalNotice),
                ) => {
                    return Err(error);
                }
                Err(Error::Timeout) => silent = true,
                Err(error) => result = error,
            }
        }
        // A network without IPv6 says nothing about a server that was silent on
        // its other address.
        Err(match result {
            Error::Io(error) if silent && address_unreachable(error.kind()) => Error::Timeout,
            result => result,
        })
    }

    async fn login_by(
        stream: TcpStream,
        server: (ServerKey, &DoorKey),
        key: &SigningKey,
        proof_kind: Kind,
        login_by: Instant,
    ) -> Result<Self, Error> {
        timeout_at(login_by, Self::login(stream, server, key, proof_kind))
            .await
            .map_err(|_| Error::Timeout)?
    }

    /// Authenticate on an open TCP stream, using the pin and door key from
    /// the configured address even if the stream crosses a port forward.
    pub async fn authenticate(
        stream: TcpStream,
        address: impl Into<ServerAddress>,
        key: &SigningKey,
    ) -> Result<Self, Error> {
        let address = address.into();
        let (pin, door) = address.require_keys()?;
        timeout(
            limits::LOGIN,
            Self::login(stream, (*pin, door), key, Kind::Proof),
        )
        .await
        .map_err(|_| Error::Timeout)?
    }

    async fn login(
        stream: TcpStream,
        (pin, door): (ServerKey, &DoorKey),
        key: &SigningKey,
        proof_kind: Kind,
    ) -> Result<Self, Error> {
        stream.set_nodelay(true)?;
        let stream = tls::connect(stream, pin, door).await?;
        let connection = stream.get_ref().1;
        let public = connection
            .peer_certificates()
            .and_then(|keys| keys.first())
            .ok_or(Error::Invalid)?
            .as_ref()
            .to_vec();
        let exporter = connection
            .export_keying_material([0; 32], tls::EXPORTER, None)
            .map_err(io::Error::other)?;
        let binding = login::Binding {
            public_key: &public,
            exporter,
        };
        let (read, mut send) = split(stream);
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
        proof.extend_from_slice(&login::prove(key, &random, version, &binding));
        // TLS already protects this frame kind and binds the proof to this stream.
        write(&mut send, &Frame::new(proof_kind, proof)).await?;
        let reply = read.read(State::Small).await.map_err(|error| match error {
            Error::Io(ref source)
                if matches!(
                    source.kind(),
                    io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::BrokenPipe
                ) =>
            {
                Error::LoginRefused
            }
            other => other,
        })?;
        let (role, door) = match (reply.kind, reply.body.as_slice()) {
            (Kind::Identity, [role, rest @ ..]) => {
                let role = Role::try_from(*role)?;
                let door = if matches!(role, Role::Device | Role::Machine) {
                    Some(DoorUpdate::from_bytes(rest)?)
                } else {
                    if !rest.is_empty() {
                        return Err(Error::Invalid);
                    }
                    None
                };
                (role, door)
            }
            (Kind::Error, [problem]) => {
                return Err(match Problem::try_from(*problem)? {
                    Problem::OlderClient => Error::OlderClient,
                    Problem::OlderServer => Error::OlderServer,
                    Problem::Removed => Error::RemovalNotice,
                    problem @ (Problem::Busy
                    | Problem::DiskFull
                    | Problem::Storage
                    | Problem::Closed) => Error::LoginProblem(problem),
                    _ => Error::Invalid,
                });
            }
            _ => return Err(Error::Invalid),
        };
        Ok(Self {
            read: Some(read),
            write: Some(send),
            role,
            server_key: pin,
            start_binding: login::StartBinding::new(key.signer(), &random, &binding),
            door,
            door_changed: false,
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
        address: impl Into<ServerAddress>,
        key: &SigningKey,
        mut retries: usize,
    ) -> Result<Self, Error> {
        let address = address.into();
        let mut backoff = Backoff::default();
        loop {
            match Self::connect_with(&address, key, None, resolve).await {
                Err(error) if retries > 0 && error.retryable_login() => {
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

    pub fn start_proof(&self, code: &StartCode) -> Frame {
        Frame::new(Kind::StartProof, self.start_binding.prove(code).into())
    }

    /// Ask to send an offer only when the connected device opens this slot.
    pub async fn offer_when_open(&mut self, slot: &[u8], offer: &[u8]) -> Result<(), Error> {
        let reply = self.ask(Frame::new(Kind::PairWait, slot.into())).await?;
        match (reply.kind, reply.body.as_slice()) {
            (Kind::Data, []) => Ok(()),
            (Kind::Ok, []) => {
                let reply = self
                    .ask(Frame::new(Kind::Offer, [slot, offer].concat()))
                    .await?;
                match (reply.kind, reply.body.as_slice()) {
                    (Kind::Ok, []) => Ok(()),
                    (Kind::Error, [problem]) => {
                        Err(Error::LoginProblem(Problem::try_from(*problem)?))
                    }
                    _ => Err(Error::Invalid),
                }
            }
            (Kind::Error, [problem]) => Err(Error::LoginProblem(Problem::try_from(*problem)?)),
            _ => Err(Error::Invalid),
        }
    }

    pub fn door_update(&self) -> Option<&DoorUpdate> {
        self.door.as_ref()
    }

    pub fn server_key(&self) -> ServerKey {
        self.server_key
    }

    fn notice_door(door: &mut Option<DoorUpdate>, frame: &Frame) -> Result<bool, Error> {
        let update = DoorUpdate::from_bytes(&frame.body)?;
        let before = door.as_ref().ok_or(Error::Invalid)?;
        if update.revision > before.revision {
            *door = Some(update);
            return Ok(true);
        }
        Ok(false)
    }

    async fn flush_heartbeat(&mut self) -> Result<(), Error> {
        if let Some((header, used)) = self.heartbeat.as_mut() {
            write_part(self.write.as_mut().ok_or(Error::Invalid)?, header, used).await?;
            self.heartbeat = None;
            self.last_write = Instant::now();
        }
        Ok(())
    }

    fn heartbeat(&mut self, kind: Kind) {
        self.heartbeat = Some(([0, 0, 0, 1, kind as u8], 0));
    }

    async fn incoming(&mut self, reply_by: Option<Instant>) -> Result<Frame, Error> {
        loop {
            self.flush_heartbeat().await?;
            let frame = tokio::select! {
                frame = self.read.as_mut().ok_or(Error::Invalid)?.read_before(self.state, reply_by) => frame?,
                _ = sleep_until(self.last_write + limits::HEARTBEAT) => {
                    self.heartbeat(Kind::Ping);
                    continue;
                }
            };
            match frame.kind {
                Kind::Ping => self.heartbeat(Kind::Pong),
                Kind::Pong => {}
                Kind::DoorKey => {
                    if Self::notice_door(&mut self.door, &frame)? {
                        return Ok(Frame::empty(Kind::DoorKey));
                    }
                }
                _ => return Ok(frame),
            }
        }
    }

    /// Discard presence updates already received before an operation starts.
    pub fn clear_machine_news(&mut self) {
        self.news.clear_machines();
    }

    /// What came before the connection ended is still handed out, and then the
    /// error. So nobody loses a command or an answer that was already here.
    pub async fn receive(&mut self) -> Result<Frame, Error> {
        if std::mem::take(&mut self.door_changed) {
            return Ok(Frame::empty(Kind::DoorKey));
        }
        if let Some(frame) = self.reliable.pop_front() {
            self.reliable_bytes -= frame.wire_len();
            return Ok(frame);
        }
        if let Some(frame) = self.news.take() {
            return Ok(frame);
        }
        if self.waiting {
            return Err(Error::Invalid);
        }
        match self.incoming(None).await {
            Ok(frame) if frame.kind.is_news() => Ok(frame),
            Ok(_) => {
                self.close();
                Err(Error::Invalid)
            }
            Err(error) => {
                self.close();
                Err(error)
            }
        }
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
        let reply = match self.request(&frame).await {
            Ok(reply) => reply,
            Err(error) => {
                self.close();
                return Err(error);
            }
        };
        self.waiting = false;
        if matches!(
            frame.kind,
            Kind::StartProof | Kind::Begin | Kind::BeginStart
        ) && reply.kind == Kind::Ok
            && matches!(self.state, State::Small)
        {
            self.state = State::Setup;
        }
        Ok(reply)
    }

    fn close(&mut self) {
        self.read = None;
        self.write = None;
    }

    async fn request(&mut self, frame: &Frame) -> Result<Frame, Error> {
        self.flush_heartbeat().await?;
        if let Some(reply) = self.send_while_reading(frame).await? {
            return Ok(reply);
        }
        let wait = match frame.kind {
            Kind::Start | Kind::RestoreChange | Kind::PairWait => limits::APPROVAL_REPLY,
            _ => limits::REPLY,
        };
        self.reply(Instant::now() + wait).await
    }

    async fn send_while_reading(&mut self, frame: &Frame) -> Result<Option<Frame>, Error> {
        let send = write(self.write.as_mut().ok_or(Error::Invalid)?, frame);
        tokio::pin!(send);
        let mut reply = None;
        loop {
            let frame = tokio::select! {
                sent = &mut send => { sent?; break; }
                frame = self.read.as_mut().ok_or(Error::Invalid)?.read(self.state) => frame?,
            };
            match frame.kind {
                Kind::Ping => self.heartbeat = Some(([0, 0, 0, 1, Kind::Pong as u8], 0)),
                Kind::Pong => {}
                Kind::DoorKey => {
                    self.door_changed |= Self::notice_door(&mut self.door, &frame)?;
                }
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

    async fn reply(&mut self, mut deadline: Instant) -> Result<Frame, Error> {
        loop {
            let frame = self.incoming(Some(deadline)).await?;
            if frame.kind.is_reply() {
                return Ok(frame);
            }
            if frame.kind == Kind::DoorKey {
                self.door_changed = true;
                continue;
            }
            if matches!(frame.kind, Kind::ForwardCommand | Kind::ForwardAnswer) {
                // The reply waited behind this transfer, so the wait starts
                // again. Only CLIENT_NEWS of these fit into one request.
                deadline = deadline.max(Instant::now() + limits::REPLY);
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

fn address_unreachable(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::AddrNotAvailable
    )
}

async fn connect_tcp(address: SocketAddr) -> io::Result<TcpStream> {
    #[cfg(test)]
    if let Ok(Some((_, delay, error))) =
        TEST_TCP.try_with(|all| all.iter().find(|one| one.0 == address).copied())
    {
        sleep(delay).await;
        if let Some(error) = error {
            return Err(error.into());
        }
    }
    TcpStream::connect(address).await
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
        *bytes += frame.wire_len();
        reliable.push_back(frame);
        // The one too many ends the connection, but it is here already.
        if reliable.len() > limits::CLIENT_NEWS || *bytes > limits::CLIENT_WAITING {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}

pub struct Backoff {
    next: Duration,
    last: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            next: limits::RETRY_FIRST,
            last: limits::RETRY_LAST,
        }
    }
}

impl Backoff {
    /// The connected device waits only a short time for a new device.
    pub fn for_pairing() -> Self {
        Self {
            last: limits::PAIR_RETRY,
            ..Self::default()
        }
    }

    pub fn next_delay(&mut self) -> Duration {
        let interval = self.next;
        self.next = (interval * 2).min(self.last);
        let mut random = [0; 1];
        let _ = getrandom::fill(&mut random);
        let jitter = interval * u32::from(random[0]) / 1024;
        if interval == self.last {
            interval - jitter
        } else {
            (interval + jitter).min(self.last)
        }
    }
}
