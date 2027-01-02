use std::{
    collections::{BTreeMap, HashMap},
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll},
};

use essorun_connection::{
    Error, Frame, Kind, News, Problem, Reader, State, door::DoorUpdate, limits as wire, login, tls,
    write,
};
use essorun_core::keys::Signer;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::{Instant, sleep, timeout, timeout_at},
};
use tokio_rustls::StartHandshake;

use crate::{
    Shared, limits,
    locked::{self, FirstBytes},
    service::Access,
};

struct Pending {
    frame: Frame,
    _bytes: OwnedSemaphorePermit,
    _shared_bytes: Option<OutgoingBody>,
    _page: Option<OwnedSemaphorePermit>,
    queued: Option<QueuedDeadline>,
}

type Deadlines = Arc<Mutex<BTreeMap<Instant, usize>>>;

struct QueuedDeadline {
    at: Instant,
    deadlines: Deadlines,
}

impl Drop for QueuedDeadline {
    fn drop(&mut self) {
        let mut deadlines = self.deadlines.lock().unwrap();
        let count = deadlines.get_mut(&self.at).unwrap();
        *count -= 1;
        if *count == 0 {
            deadlines.remove(&self.at);
        }
    }
}

pub(crate) struct Outbox {
    control: mpsc::Sender<Pending>,
    replies: mpsc::Sender<Pending>,
    control_bytes: Arc<Semaphore>,
    reply_bytes: Arc<Semaphore>,
    outgoing: Arc<Semaphore>,
    signer_outgoing: Arc<Semaphore>,
    deadlines: Deadlines,
    page: Arc<Semaphore>,
    news: Arc<PendingNews>,
    _close: watch::Sender<()>,
}

#[derive(Debug)]
pub(crate) enum SendError {
    SharedFull,
    PeerFull,
}

impl From<SendError> for Problem {
    fn from(_: SendError) -> Self {
        Self::Busy
    }
}

pub(crate) struct FrameMemory {
    incoming: Arc<Semaphore>,
    outgoing: Arc<Semaphore>,
    reads: SignerShares,
    writes: SignerShares,
}

type SignerShares = Mutex<HashMap<Signer, Weak<Semaphore>>>;

struct LargeBody {
    _signer: OwnedSemaphorePermit,
    _bytes: OwnedSemaphorePermit,
}

struct OutgoingBody {
    _signer: OwnedSemaphorePermit,
    _bytes: OwnedSemaphorePermit,
}

fn signer_share(shares: &SignerShares, signer: Signer, capacity: usize) -> Arc<Semaphore> {
    let mut shares = shares.lock().unwrap();
    shares.retain(|_, share| share.strong_count() > 0);
    shares
        .get(&signer)
        .and_then(Weak::upgrade)
        .unwrap_or_else(|| {
            let share = Arc::new(Semaphore::new(capacity));
            shares.insert(signer, Arc::downgrade(&share));
            share
        })
}

impl FrameMemory {
    pub fn new() -> Self {
        Self {
            incoming: Arc::new(Semaphore::new(limits::MEMBER_BODY_BYTES)),
            outgoing: Arc::new(Semaphore::new(limits::OUTGOING_BODY_BYTES)),
            reads: SignerShares::default(),
            writes: SignerShares::default(),
        }
    }

    fn outbox(&self, signer: Signer) -> (Outbox, Inbox) {
        Outbox::new(
            self.outgoing.clone(),
            signer_share(&self.writes, signer, limits::OUTGOING_BYTES_PER_SIGNER),
        )
    }

    async fn reserve(&self, signer: Signer, bytes: usize) -> Result<Option<LargeBody>, Error> {
        if bytes <= limits::UNGUARDED_BODY_BYTES {
            return Ok(None);
        }
        // Only two requests per signer may reach the shared queue. Wait for
        // both places within one deadline before allocating any body bytes.
        let deadline = Instant::now() + limits::LARGE_BODY_WAIT;
        timeout_at(deadline, async {
            let signer = signer_share(&self.reads, signer, limits::LARGE_BODIES_PER_SIGNER)
                .acquire_owned()
                .await
                .map_err(|_| Error::Invalid)?;
            let bytes = self
                .incoming
                .clone()
                .acquire_many_owned(bytes as u32)
                .await
                .map_err(|_| Error::Invalid)?;
            if Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            Ok(Some(LargeBody {
                _signer: signer,
                _bytes: bytes,
            }))
        })
        .await
        .map_err(|_| Error::Timeout)?
    }
}

struct Inbox {
    control: mpsc::Receiver<Pending>,
    replies: mpsc::Receiver<Pending>,
    news: Arc<PendingNews>,
    close: watch::Receiver<()>,
}

#[derive(Default)]
struct PendingNews {
    marks: Mutex<News>,
    changed: Notify,
}

impl PendingNews {
    async fn next(&self) -> Frame {
        loop {
            if let Some(frame) = self.marks.lock().unwrap().take() {
                return frame;
            }
            self.changed.notified().await;
        }
    }
}

impl Outbox {
    fn new(outgoing: Arc<Semaphore>, signer_outgoing: Arc<Semaphore>) -> (Self, Inbox) {
        let (control, control_rx) = mpsc::channel(limits::WAITING_FRAMES);
        let (replies, reply_rx) = mpsc::channel(limits::REPLY_FRAMES);
        let (close, close_rx) = watch::channel(());
        let news = Arc::new(PendingNews::default());
        (
            Self {
                control,
                replies,
                news: news.clone(),
                _close: close,
                control_bytes: Arc::new(Semaphore::new(limits::CONTROL_BYTES)),
                reply_bytes: Arc::new(Semaphore::new(limits::REPLY_BYTES)),
                outgoing,
                signer_outgoing,
                deadlines: Deadlines::default(),
                page: Arc::new(Semaphore::new(1)),
            },
            Inbox {
                control: control_rx,
                replies: reply_rx,
                news,
                close: close_rx,
            },
        )
    }

    pub fn mark(&self, frame: Frame) -> Result<(), Problem> {
        let result = self
            .news
            .marks
            .lock()
            .unwrap()
            .mark_with_limit(frame, limits::NEWS_MARKS_PER_PEER)
            .map_err(|_| Problem::Busy)?;
        debug_assert!(result.is_none());
        self.news.changed.notify_one();
        Ok(())
    }

    pub fn expired(&self, now: Instant) -> bool {
        self.deadlines
            .lock()
            .unwrap()
            .first_key_value()
            .is_some_and(|(at, _)| now >= *at)
    }

    pub fn send(&self, frame: Frame, bulk: bool) -> Result<(), SendError> {
        let memory = frame.body.capacity().max(frame.wire_len());
        let shared_bytes = if memory > limits::UNGUARDED_OUTGOING_BYTES {
            let memory = u32::try_from(memory).map_err(|_| SendError::SharedFull)?;
            Some(OutgoingBody {
                _signer: self
                    .signer_outgoing
                    .clone()
                    .try_acquire_many_owned(memory)
                    .map_err(|_| SendError::SharedFull)?,
                _bytes: self
                    .outgoing
                    .clone()
                    .try_acquire_many_owned(memory)
                    .map_err(|_| SendError::SharedFull)?,
            })
        } else {
            None
        };
        let reply =
            frame.kind.is_reply() || (frame.kind == Kind::ForwardAnswer && frame.body.len() == 16);
        let (queue, allowance) = if reply {
            (&self.replies, &self.reply_bytes)
        } else {
            (&self.control, &self.control_bytes)
        };
        let page = if reply && bulk {
            Some(
                self.page
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| SendError::PeerFull)?,
            )
        } else {
            None
        };
        let bytes = allowance
            .clone()
            .try_acquire_many_owned(frame.wire_len() as u32)
            .map_err(|_| SendError::PeerFull)?;
        let queued = (shared_bytes.is_some() || frame.kind == Kind::ForwardCommand).then(|| {
            let at = Instant::now() + limits::OUTGOING_WAIT;
            *self.deadlines.lock().unwrap().entry(at).or_default() += 1;
            QueuedDeadline {
                at,
                deadlines: self.deadlines.clone(),
            }
        });
        queue
            .try_send(Pending {
                frame,
                queued,
                _bytes: bytes,
                _shared_bytes: shared_bytes,
                _page: page,
            })
            .map_err(|_| SendError::PeerFull)
    }
}

pub(crate) async fn serve(
    stream: TcpStream,
    address: SocketAddr,
    mut place: HelloPlace,
    legacy_greeting: bool,
    tls: Arc<rustls::ServerConfig>,
    public_key: Arc<[u8]>,
    #[cfg(feature = "test-frames")] test_frames: Option<Arc<std::path::Path>>,
) {
    let service = place.service.clone();
    if stream.set_nodelay(true).is_err() {
        return;
    }
    let hello = tokio::select! {
        biased;
        _ = place.place.as_mut().unwrap().gone.changed() => return,
        result = locked::hello(stream, legacy_greeting) => result,
    };
    let (hello, pool) = {
        let mut service = service.lock().unwrap();
        let place = place.place.take().unwrap();
        // Eviction may have won the race just after the read finished.
        if !service.end_hello(&place) {
            return;
        }
        let Ok(Some(hello)) = hello else {
            service.refused_hello();
            return;
        };
        let pool = service.accept_hello(
            address.ip(),
            hello.client_hello().server_name(),
            place.reserved,
        );
        (hello, pool)
    };
    let Some((peer, mut tentative, door)) = pool else {
        return;
    };
    let guard = PeerGuard { service, peer };
    tokio::select! {
        biased;
        _ = tentative.changed() => {}
        _ = talk(
            &guard, hello, tls, &public_key, door,
            #[cfg(feature = "test-frames")]
            (test_frames.as_deref(), address),
        ) => {}
    }
}

pub(crate) struct HelloPlace {
    service: Shared,
    place: Option<crate::service::FirstPlace>,
}

impl HelloPlace {
    pub fn new(service: Shared, place: crate::service::FirstPlace) -> Self {
        Self {
            service,
            place: Some(place),
        }
    }
}

impl Drop for HelloPlace {
    fn drop(&mut self) {
        if let Some(place) = &self.place
            && let Ok(mut service) = self.service.lock()
        {
            service.end_hello(place);
        }
    }
}

struct PeerGuard {
    service: Shared,
    peer: u64,
}

impl Drop for PeerGuard {
    fn drop(&mut self) {
        if let Ok(mut service) = self.service.lock() {
            service.disconnect(self.peer);
        }
    }
}

#[cfg(test)]
tokio::task_local! {
    static CHECK_RECORD_BUFFER: fn(&mut rustls::ServerConnection);
}

async fn talk(
    guard: &PeerGuard,
    hello: StartHandshake<FirstBytes>,
    config: Arc<rustls::ServerConfig>,
    public_key: &[u8],
    door: bool,
    #[cfg(feature = "test-frames")] test_frames: (Option<&std::path::Path>, SocketAddr),
) -> Result<(), Error> {
    let started = Instant::now();
    let deadline = started
        + if door {
            wire::LOGIN
        } else {
            limits::NO_DOOR_LOGIN
        };
    let handshake = timeout_at(deadline, hello.into_stream(config))
        .await
        .map_err(|_| Error::Timeout)
        .and_then(|result| result.map_err(Error::from));
    let mut stream = handshake.inspect_err(|_| {
        guard.service.lock().unwrap().refused_login(guard.peer);
    })?;
    let binding = login::Binding {
        public_key,
        exporter: stream
            .get_ref()
            .1
            .export_keying_material([0; 32], tls::EXPORTER, None)
            .map_err(io::Error::other)?,
    };
    // Rustls may buffer the final record if the socket stops accepting bytes.
    // The writer below drains each record before handing over another one.
    limit_tls_output(stream.get_mut().1);
    #[cfg(test)]
    if CHECK_RECORD_BUFFER
        .try_with(|check| check(stream.get_mut().1))
        .is_ok()
    {
        return Ok(());
    }
    #[cfg(feature = "test-frames")]
    if let Some(folder) = test_frames.0
        && let Some((mut transport, application)) =
            crate::test_frames::local_pair(folder, test_frames.1).await
    {
        return tokio::select! {
            result = tokio::io::copy_bidirectional(&mut stream, &mut transport) => result.map(|_| ()).map_err(Error::from),
            result = talk_locked(guard, application, &binding, deadline) => result,
        };
    }
    talk_locked(guard, stream, &binding, deadline).await
}

async fn talk_locked(
    guard: &PeerGuard,
    stream: impl AsyncRead + AsyncWrite + Unpin,
    binding: &login::Binding<'_>,
    deadline: Instant,
) -> Result<(), Error> {
    let (read, mut send) = tokio::io::split(stream);
    let mut read = Reader::with_frame_timeout(ProgressReader {
        peer: guard,
        stream: read,
        // The attached peer starts with a fresh timestamp. Skip the lock
        // for progress during the login itself.
        next_update: Instant::now() + wire::LOGIN,
    });
    let accepted = timeout_at(deadline, async {
        let challenge = login::challenge()?;
        let mut greeting = login::VERSION.to_be_bytes().to_vec();
        greeting.extend_from_slice(&challenge);
        write(&mut send, &Frame::new(Kind::Challenge, greeting)).await?;
        let proof = read.read(State::Small).await?;
        let checking = proof.kind == Kind::CheckMachine;
        if !matches!(proof.kind, Kind::Proof | Kind::CheckMachine) || proof.body.len() != 98 {
            return Err(Error::Invalid);
        }
        let version = u16::from_be_bytes(proof.body[..2].try_into().unwrap());
        if version != login::VERSION {
            let problem = if version < login::VERSION {
                Problem::OlderClient
            } else {
                Problem::OlderServer
            };
            write(&mut send, &Frame::problem(problem)).await?;
            return Err(Error::Invalid);
        }
        let proof = &proof.body[2..];
        let claimed = login::signer(proof).ok();
        let pause = guard
            .service
            .lock()
            .unwrap()
            .proof_delay(guard.peer, claimed)
            .ok_or(Error::Invalid)?;
        if !pause.is_zero() {
            sleep(pause).await;
        }
        let signer = login::check(proof, &challenge, version, binding).inspect_err(|_| {
            guard.service.lock().unwrap().failed_proof(guard.peer);
        })?;
        let attached = {
            let mut service = guard.service.lock().unwrap();
            let memory = service.frame_memory.clone();
            let (out, inbox) = memory.outbox(signer);
            let attached = if checking {
                service.attach_address_check(guard.peer, signer, out)
            } else {
                service.attach(guard.peer, signer, out)
            };
            attached.map(|access| {
                service.bind_start(
                    guard.peer,
                    login::StartBinding::new(signer, &challenge, binding),
                );
                let door = access.known().then(|| service.door_updates());
                (access, inbox, door, checking, signer, memory)
            })
        };
        match attached {
            Ok(attached) => Ok(attached),
            Err(problem) => {
                let reply = guard.service.lock().unwrap().login_problem(signer, problem);
                if let Some(reply) = reply {
                    write(&mut send, &Frame::problem(reply)).await?;
                    let _ = send.shutdown().await;
                    if reply == Problem::Removed {
                        // This advisory does not replace the signed list.
                        return Err(Error::RemovalNotice);
                    }
                }
                Err(Error::Invalid)
            }
        }
    })
    .await
    .map_err(|_| Error::Timeout)
    .and_then(|result| result);
    let (access, inbox, door, checking, signer, memory) = match accepted {
        Ok(accepted) => accepted,
        Err(error) => {
            guard.service.lock().unwrap().refused_login(guard.peer);
            return Err(error);
        }
    };
    #[cfg(test)]
    if std::env::var_os("ESSORUN_FIXTURE_CUT").as_deref() == Some("measure-locked".as_ref()) {
        let budget = if door.is_some() {
            wire::LOGIN
        } else {
            limits::NO_DOOR_LOGIN
        };
        let login = Instant::now().saturating_duration_since(deadline - budget);
        crate::log(format_args!("TLS server login: {} µs", login.as_micros()));
    }
    let Inbox {
        control,
        replies,
        news,
        mut close,
    } = inbox;
    let receive = read_messages(guard, read, access.known(), signer, &memory);
    let mut output = FencedWriter {
        peer: guard,
        stream: send,
    };
    let result = tokio::select! {
        biased;
        _ = close.changed() => Ok(()),
        _ = sleep(wire::LOGIN), if checking => Ok(()),
        result = receive => result,
        result = write_messages(&mut output, access, control, replies, news, door) => result,
    };
    if result.is_ok() {
        let _ = timeout(limits::ACCEPT_PAUSE, output.shutdown()).await;
    }
    result
}

// A slow upload can be alive long before its frame is complete. Sample
// incoming bytes without taking the service lock for every chunk.
struct ProgressReader<'a, R> {
    peer: &'a PeerGuard,
    stream: R,
    next_update: Instant,
}

impl<R: AsyncRead + Unpin> AsyncRead for ProgressReader<'_, R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buffer.filled().len();
        let result = Pin::new(&mut this.stream).poll_read(cx, buffer);
        if matches!(result, Poll::Ready(Ok(()))) && buffer.filled().len() > before {
            let now = Instant::now();
            if now >= this.next_update {
                this.peer
                    .service
                    .lock()
                    .unwrap()
                    .received(this.peer.peer, now);
                this.next_update = now + wire::HEARTBEAT / 4;
            }
        }
        result
    }
}

async fn read_messages(
    guard: &PeerGuard,
    mut reader: Reader<impl AsyncRead + Unpin>,
    known: bool,
    signer: Signer,
    memory: &FrameMemory,
) -> Result<(), Error> {
    let rate = if known {
        limits::MEMBER_MESSAGES
    } else {
        limits::STRANGER_MESSAGES
    };
    let mut budget = limits::Bucket::new();
    loop {
        let state = guard
            .service
            .lock()
            .unwrap()
            .read_state(guard.peer)
            .ok_or(Error::Invalid)?;
        let (frame, held) = if matches!(state, State::Member | State::Setup) {
            reader
                .read_guarded(state, limits::LARGE_BODY_LIFE, async |bytes| {
                    memory.reserve(signer, bytes).await
                })
                .await?
        } else {
            (reader.read(state).await?, None)
        };
        while let Err(wait) = budget.take(Instant::now(), rate) {
            sleep(wait).await;
        }
        let open = guard.service.lock().unwrap().handle(guard.peer, frame);
        drop(held);
        if !open {
            return Ok(());
        }
        // A peer that always has another frame ready must still let its writer run.
        tokio::task::yield_now().await;
    }
}

// One plaintext chunk fits in one TLS record. The service lock fences both
// the handoff and any flush against membership removal.
const RECORD_PLAINTEXT: usize = 8 * 1024;

fn limit_tls_output(connection: &mut rustls::ServerConnection) {
    connection.set_buffer_limit(Some(RECORD_PLAINTEXT));
}

struct FencedWriter<'a, W> {
    peer: &'a PeerGuard,
    stream: W,
}

impl<W: AsyncWrite + Unpin> AsyncWrite for FencedWriter<'_, W> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let Ok(service) = this.peer.service.lock() else {
            return Poll::Ready(Err(io::Error::other("Server state is unavailable.")));
        };
        if service.read_state(this.peer.peer).is_none() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        std::task::ready!(Pin::new(&mut this.stream).poll_flush(cx))?;
        Pin::new(&mut this.stream).poll_write(cx, &bytes[..bytes.len().min(RECORD_PLAINTEXT)])
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let service = this.peer.service.lock().unwrap();
        if service.read_state(this.peer.peer).is_none() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Pin::new(&mut this.stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let service = this.peer.service.lock().unwrap();
        if service.read_state(this.peer.peer).is_none() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Pin::new(&mut this.stream).poll_shutdown(cx)
    }
}

async fn write_messages(
    mut stream: impl AsyncWrite + Unpin,
    access: Access,
    mut control: mpsc::Receiver<Pending>,
    mut replies: mpsc::Receiver<Pending>,
    news: Arc<PendingNews>,
    mut door: Option<watch::Receiver<DoorUpdate>>,
) -> Result<(), Error> {
    let mut identity = vec![access.role() as u8];
    if let Some(door) = &mut door {
        identity.extend(door.borrow_and_update().to_bytes());
    }
    write(&mut stream, &Frame::new(Kind::Identity, identity)).await?;
    loop {
        let next = tokio::select! {
            biased;
            update = changed_door(&mut door) => {
                write(&mut stream, &Frame::new(Kind::DoorKey, update)).await?;
                continue;
            }
            frame = replies.recv() => frame,
            frame = control.recv() => frame,
            frame = news.next() => {
                write(&mut stream, &frame).await?;
                continue;
            }
            _ = sleep(wire::HEARTBEAT) => {
                write(&mut stream, &Frame::empty(Kind::Ping)).await?;
                continue;
            }
        };
        let Some(mut next) = next else {
            return Ok(());
        };
        if next
            .queued
            .take()
            .is_some_and(|queued| Instant::now() >= queued.at)
        {
            return Err(Error::Timeout);
        }
        // Progress on this byte stream counts as a sign of life. The other
        // direction keeps reading and writing its own heartbeat independently.
        timeout(
            wire::frame_time(next.frame.wire_len() - 4),
            write(&mut stream, &next.frame),
        )
        .await
        .map_err(|_| Error::Timeout)??;
        drop(next);
        tokio::task::yield_now().await;
    }
}

async fn changed_door(door: &mut Option<watch::Receiver<DoorUpdate>>) -> Vec<u8> {
    if let Some(door) = door
        && door.changed().await.is_ok()
    {
        return door.borrow_and_update().to_bytes();
    }
    std::future::pending().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_core::keys::SigningKey;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn large_body_room_is_shared_in_order_and_small_bodies_bypass_it() {
        let size = limits::UNGUARDED_BODY_BYTES + 1;
        let memory = FrameMemory {
            incoming: Arc::new(Semaphore::new(3 * size)),
            ..FrameMemory::new()
        };
        let first = SigningKey::random().signer();
        let second = SigningKey::random().signer();
        let earlier = SigningKey::random().signer();
        let later = SigningKey::random().signer();
        let first_body = memory.reserve(first, size).await.unwrap().unwrap();
        let second_body = memory.reserve(first, size).await.unwrap().unwrap();
        let mut own_waiter = std::pin::pin!(memory.reserve(first, size));
        assert!(timeout(Duration::ZERO, &mut own_waiter).await.is_err());
        let other_body = memory.reserve(second, size).await.unwrap().unwrap();
        assert_eq!(memory.incoming.available_permits(), 0);
        assert!(memory.reserve(first, size - 1).await.unwrap().is_none());

        let mut waiting = std::pin::pin!(memory.reserve(earlier, size));
        assert!(timeout(Duration::ZERO, &mut waiting).await.is_err());
        drop(first_body);
        let mut next = std::pin::pin!(memory.reserve(later, size));
        assert!(timeout(Duration::ZERO, &mut next).await.is_err());
        let earlier_body = waiting.await.unwrap().unwrap();
        drop(earlier_body);
        let later_body = next.await.unwrap().unwrap();

        assert!(matches!(
            timeout(
                limits::LARGE_BODY_WAIT + Duration::from_secs(1),
                memory.reserve(earlier, size)
            )
            .await,
            Ok(Err(Error::Timeout))
        ));
        drop((later_body, second_body, other_body));
        assert_eq!(memory.incoming.available_permits(), 3 * size);
    }

    #[tokio::test(start_paused = true)]
    async fn two_waiters_for_bytes_and_more_for_their_signer_leave_room_for_another_signer() {
        let size = limits::UNGUARDED_BODY_BYTES + 1;
        let memory = FrameMemory {
            incoming: Arc::new(Semaphore::new(5 * size)),
            ..FrameMemory::new()
        };
        let blocker = SigningKey::random().signer();
        let first = SigningKey::random().signer();
        let second = SigningKey::random().signer();
        let occupied = memory.reserve(blocker, 5 * size).await.unwrap();
        let mut a = std::pin::pin!(memory.reserve(first, 2 * size));
        let mut b = std::pin::pin!(memory.reserve(first, 2 * size));
        let mut c = std::pin::pin!(memory.reserve(first, size));
        let mut d = std::pin::pin!(memory.reserve(first, size));
        let mut other = std::pin::pin!(memory.reserve(second, size));
        assert!(timeout(Duration::ZERO, &mut a).await.is_err());
        assert!(timeout(Duration::ZERO, &mut b).await.is_err());
        assert!(timeout(Duration::ZERO, &mut c).await.is_err());
        assert!(timeout(Duration::ZERO, &mut d).await.is_err());
        assert!(timeout(Duration::ZERO, &mut other).await.is_err());
        drop(occupied);
        let a = a.await.unwrap().unwrap();
        let b = b.await.unwrap().unwrap();
        let other = timeout(Duration::ZERO, &mut other)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(memory.incoming.available_permits(), 0);
        assert!(timeout(Duration::ZERO, &mut c).await.is_err());
        assert!(timeout(Duration::ZERO, &mut d).await.is_err());
        drop((a, b, other));
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_for_one_signer_and_for_bytes_uses_one_deadline() {
        let size = limits::UNGUARDED_BODY_BYTES + 1;
        let memory = FrameMemory {
            incoming: Arc::new(Semaphore::new(2 * size)),
            ..FrameMemory::new()
        };
        let signer = SigningKey::random().signer();
        let a = memory.reserve(signer, size).await.unwrap();
        let b = memory.reserve(signer, size).await.unwrap();
        let mut waiting = std::pin::pin!(memory.reserve(signer, 2 * size));
        assert!(
            timeout(Duration::from_secs(19), &mut waiting)
                .await
                .is_err()
        );
        drop(a);
        assert!(matches!(
            timeout(Duration::from_secs(2), &mut waiting).await,
            Ok(Err(Error::Timeout))
        ));
        assert_eq!(memory.incoming.available_permits(), size);
        drop(b);
    }

    #[tokio::test]
    async fn cutting_a_large_read_releases_its_room() {
        let memory = FrameMemory::new();
        let signer = SigningKey::random().signer();
        let (mut writer, stream) = tokio::io::duplex(16);
        let mut reader = Reader::with_frame_timeout(stream);
        let size = limits::UNGUARDED_BODY_BYTES + 1;
        writer.write_u32((size + 1) as u32).await.unwrap();
        writer.write_u8(Kind::Entry as u8).await.unwrap();
        {
            let mut read = std::pin::pin!(reader.read_guarded(
                State::Member,
                limits::LARGE_BODY_LIFE,
                async |bytes| memory.reserve(signer, bytes).await,
            ));
            assert!(timeout(Duration::ZERO, &mut read).await.is_err());
            assert_eq!(
                memory.incoming.available_permits(),
                limits::MEMBER_BODY_BYTES - size
            );
            drop(writer);
            assert!(matches!(read.await, Err(Error::Io(_))));
        }
        assert_eq!(
            memory.incoming.available_permits(),
            limits::MEMBER_BODY_BYTES
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_wire_body_can_arrive_at_the_supported_read_rate() {
        let size = wire::COMMAND - 1;
        let (mut writer, stream) = tokio::io::duplex(16 * 1024);
        let mut reader = Reader::with_frame_timeout(stream);
        let send = async {
            writer.write_u32((size + 1) as u32).await.unwrap();
            writer.write_u8(Kind::Command as u8).await.unwrap();
            let chunk = [7; 8 * 1024];
            for start in (0..size).step_by(chunk.len()) {
                sleep(Duration::from_secs(1)).await;
                writer
                    .write_all(&chunk[..(size - start).min(chunk.len())])
                    .await
                    .unwrap();
            }
        };
        let memory = FrameMemory::new();
        let signer = SigningKey::random().signer();
        let read = reader.read_guarded(State::Member, limits::LARGE_BODY_LIFE, async |bytes| {
            memory.reserve(signer, bytes).await
        });
        tokio::pin!(read);
        tokio::select! {
            result = &mut read => {
                let (frame, held) = result.unwrap();
                assert_eq!(frame.body.len(), size);
                assert_eq!(frame.body.last(), Some(&7));
                drop(held);
            }
            () = send => assert_eq!(read.await.unwrap().0.body.len(), size),
        }
        assert_eq!(
            memory.incoming.available_permits(),
            limits::MEMBER_BODY_BYTES
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_large_body_has_an_absolute_read_deadline() {
        let (mut writer, stream) = tokio::io::duplex(16);
        let mut reader = Reader::with_frame_timeout(stream);
        let mut header = (1024_u32 * 1024 + 1).to_be_bytes().to_vec();
        header.push(Kind::Command as u8);
        writer.write_all(&header).await.unwrap();
        let send = async {
            for _ in 0..14 {
                sleep(Duration::from_secs(10)).await;
                writer.write_all(&[0]).await.unwrap();
            }
            sleep(Duration::from_secs(11)).await;
        };
        let memory = FrameMemory::new();
        let signer = SigningKey::random().signer();
        let read = reader.read_guarded(State::Member, limits::LARGE_BODY_LIFE, async |bytes| {
            memory.reserve(signer, bytes).await
        });
        tokio::pin!(read);
        tokio::select! {
            result = &mut read => assert!(matches!(result, Err(Error::Timeout))),
            _ = send => panic!("a 1 MiB body still had its allocation at 151 seconds"),
        }
        assert_eq!(
            memory.incoming.available_permits(),
            limits::MEMBER_BODY_BYTES
        );
    }

    #[tokio::test]
    async fn talk_buffers_at_most_one_application_record() {
        use std::io::Write;
        use tokio::net::TcpListener;

        fn check(connection: &mut rustls::ServerConnection) {
            let plaintext = [0; 2 * RECORD_PLAINTEXT];
            assert_eq!(
                connection.writer().write(&plaintext).unwrap(),
                RECORD_PLAINTEXT
            );
            assert_eq!(connection.writer().write(&plaintext).unwrap(), 0);
            let mut record = Vec::new();
            connection.write_tls(&mut record).unwrap();
            let length = usize::from(u16::from_be_bytes(record[3..5].try_into().unwrap()));
            assert_eq!(record.len(), 5 + length);
            assert!(length <= RECORD_PLAINTEXT + 32);
        }

        let folder = tempfile::tempdir().unwrap();
        let db = crate::Db::open(folder.path()).unwrap();
        let service = Arc::new(std::sync::Mutex::new(crate::Service::load(db).unwrap()));
        let (config, public) = tls::server_config(&tls::generate_private_key().unwrap()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = listener.local_addr().unwrap();
        let server = async {
            let (stream, _address) = listener.accept().await.unwrap();
            let hello = locked::hello(stream, false).await.unwrap().unwrap();
            let guard = PeerGuard { service, peer: 0 };
            CHECK_RECORD_BUFFER
                .scope(
                    check,
                    talk(
                        &guard,
                        hello,
                        config,
                        &public,
                        true,
                        #[cfg(feature = "test-frames")]
                        (None, _address),
                    ),
                )
                .await
                .unwrap();
        };
        let client = async {
            let stream = TcpStream::connect(socket).await.unwrap();
            let config = tls::client_config(tls::fingerprint(&public)).unwrap();
            tokio_rustls::TlsConnector::from(config)
                .connect("relay.example".try_into().unwrap(), stream)
                .await
                .unwrap()
        };
        let _ = tokio::join!(server, client);
    }

    #[tokio::test(start_paused = true)]
    async fn an_expired_command_ends_the_connection_before_writing_another() {
        let (out, inbox) = FrameMemory::new().outbox(SigningKey::random().signer());
        out.send(Frame::new(Kind::ForwardCommand, vec![1]), false)
            .unwrap();
        tokio::time::advance(limits::OUTGOING_WAIT).await;
        out.send(Frame::new(Kind::ForwardCommand, vec![2]), false)
            .unwrap();
        let (send, read) = tokio::io::duplex(128);
        let write = tokio::spawn(async move {
            write_messages(
                send,
                Access::Unknown,
                inbox.control,
                inbox.replies,
                inbox.news,
                None,
            )
            .await
        });
        let mut read = Reader::new(read);
        assert_eq!(read.read(State::Small).await.unwrap().kind, Kind::Identity);
        assert!(matches!(read.read(State::Small).await, Err(Error::Io(_))));
        assert!(matches!(write.await.unwrap(), Err(Error::Timeout)));
    }
}

#[cfg(test)]
mod reply_tests {
    use super::*;
    use essorun_core::keys::SigningKey;

    #[test]
    fn one_reader_with_many_connections_leaves_room_for_another_readers_pages() {
        let memory = FrameMemory::new();
        let reader = SigningKey::random().signer();
        let size = 4 * 1024 * 1024 - 5;
        let page = Frame::new(Kind::Data, vec![0; size]);
        let mut held = Vec::new();
        let mut refused = 0;
        for _ in 0..16 {
            let (out, inbox) = memory.outbox(reader);
            match out.send(page.clone(), true) {
                Ok(()) => held.push((out, inbox)),
                Err(SendError::SharedFull) => refused += 1,
                Err(SendError::PeerFull) => panic!("a new outbox should be empty"),
            }
        }
        assert_eq!(
            held.len(),
            limits::OUTGOING_BYTES_PER_SIGNER / page.wire_len()
        );
        assert_eq!(held.len() + refused, 16);
        let (other, mut inbox) = memory.outbox(SigningKey::random().signer());
        other.send(page.clone(), true).unwrap();
        assert_eq!(inbox.take_reply(), Some(page));
    }

    #[test]
    fn replies_have_space_when_forwarding_is_full() {
        let (out, _inbox) = FrameMemory::new().outbox(SigningKey::random().signer());
        let fixed = Frame::empty(Kind::ForwardCommand).wire_len();
        let first = wire::COMMAND - 1;
        let second = limits::CONTROL_BYTES - first - 2 * fixed;
        for size in [first, second] {
            out.send(Frame::new(Kind::ForwardCommand, vec![0; size]), false)
                .unwrap();
        }
        assert!(out.send(Frame::empty(Kind::ForwardCommand), false).is_err());
        out.send(Frame::empty(Kind::Ok), false).unwrap();

        let (out, _inbox) = FrameMemory::new().outbox(SigningKey::random().signer());
        for _ in 0..limits::WAITING_FRAMES {
            out.send(Frame::empty(Kind::ForwardCommand), false).unwrap();
        }
        out.send(Frame::problem(Problem::Busy), false).unwrap();
    }

    #[test]
    fn outboxes_share_room_without_blocking_small_replies() {
        let size = limits::UNGUARDED_OUTGOING_BYTES;
        let memory = FrameMemory {
            outgoing: Arc::new(Semaphore::new(size + 5)),
            ..FrameMemory::new()
        };
        let (first, mut first_inbox) = memory.outbox(SigningKey::random().signer());
        let (second, mut second_inbox) = memory.outbox(SigningKey::random().signer());
        let page = Frame::new(Kind::Data, vec![0; size]);
        first.send(page.clone(), false).unwrap();
        assert!(matches!(
            second.send(page.clone(), true),
            Err(SendError::SharedFull)
        ));
        second.send(Frame::empty(Kind::Ok), false).unwrap();
        let answer = Frame::new(Kind::ForwardAnswer, vec![0; size]);
        assert!(matches!(
            second.send(answer, false),
            Err(SendError::SharedFull)
        ));
        assert_eq!(second_inbox.take_reply(), Some(Frame::empty(Kind::Ok)));
        assert_eq!(first_inbox.take_reply(), Some(page.clone()));
        second.send(page.clone(), true).unwrap();
        assert_eq!(second_inbox.take_reply(), Some(page));
        assert_eq!(memory.outgoing.available_permits(), size + 5);
    }
}

#[cfg(test)]
impl Outbox {
    pub(crate) fn recorded() -> (Self, impl FnMut() -> Option<Frame>) {
        Self::recorded_with_room(limits::OUTGOING_BODY_BYTES)
    }

    pub(crate) fn recorded_with_room(bytes: usize) -> (Self, impl FnMut() -> Option<Frame>) {
        let memory = FrameMemory {
            outgoing: Arc::new(Semaphore::new(bytes)),
            ..FrameMemory::new()
        };
        let (out, mut inbox) = memory.outbox(essorun_core::keys::SigningKey::random().signer());
        (out, move || inbox.take_reply())
    }
}

#[cfg(test)]
impl Inbox {
    fn take_reply(&mut self) -> Option<Frame> {
        self.replies.try_recv().ok().map(|pending| pending.frame)
    }
}

#[cfg(test)]
mod rate_tests {
    use super::*;
    use essorun_core::{
        devices::{DeviceList, Kind as MemberKind, Known},
        id::Id,
        keys::DeviceKeys,
        members::ServerState,
        name::Name,
        recovery::RecoveryKey,
    };
    use tokio::{io::AsyncWriteExt, time::advance};

    fn known_computer() -> (tempfile::TempDir, Shared, DeviceKeys) {
        let folder = tempfile::tempdir().unwrap();
        let mut db = crate::Db::open(folder.path()).unwrap();
        let keys = DeviceKeys::random();
        let owner = Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Computer,
            name: Name::new("Owner").unwrap(),
        };
        let first = DeviceList::start(&owner, &keys.signing, &RecoveryKey::random()).unwrap();
        let state = ServerState::start(&first.to_bytes()).unwrap();
        db.save_members(&state, true, true).unwrap();
        (
            folder,
            Arc::new(Mutex::new(crate::Service::load(db).unwrap())),
            keys,
        )
    }

    #[tokio::test]
    async fn the_writer_is_fenced_after_membership_removal() {
        use essorun_core::devices::Edit;
        let folder = tempfile::tempdir().unwrap();
        let owner = DeviceKeys::random();
        let removed = DeviceKeys::random();
        let known = |keys: &DeviceKeys| Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Computer,
            name: Name::new("Computer").unwrap(),
        };
        let first =
            DeviceList::start(&known(&owner), &owner.signing, &RecoveryKey::random()).unwrap();
        let mut state = ServerState::start(&first.to_bytes()).unwrap();
        let list = DeviceList::started(&first, None, &owner, &state.view(owner.id().signer, 0))
            .unwrap()
            .list;
        let add = list
            .change(&owner.signing, Edit::Add(&known(&removed)))
            .unwrap();
        state.apply(&add.to_bytes()).unwrap();
        let list = list
            .follow(&owner, &state.view(owner.id().signer, 1), Some(&add))
            .unwrap()
            .list;
        let mut db = crate::Db::open(folder.path()).unwrap();
        db.save_members(&state, true, true).unwrap();
        let mut service = crate::Service::load(db).unwrap();
        let (owner_id, _) = service.accept([10, 0, 0, 1].into()).unwrap();
        let (removed_id, _) = service.accept([10, 0, 0, 2].into()).unwrap();
        for (id, keys) in [(owner_id, &owner), (removed_id, &removed)] {
            let (out, _reply) = Outbox::recorded();
            service.attach(id, keys.id().signer, out).unwrap();
        }
        let guard = PeerGuard {
            service: Arc::new(Mutex::new(service)),
            peer: removed_id,
        };
        let mut writer = FencedWriter {
            peer: &guard,
            stream: tokio::io::sink(),
        };
        writer.write_all(b"before removal").await.unwrap();
        let change = list
            .change(
                &owner.signing,
                Edit::Remove {
                    signers: &[removed.id().signer],
                    words: None,
                },
            )
            .unwrap();
        guard
            .service
            .lock()
            .unwrap()
            .handle(owner_id, Frame::new(Kind::Change, change.to_bytes()));
        for result in [
            writer.write_all(b"after removal").await,
            writer.flush().await,
            writer.shutdown().await,
        ] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn bytes_in_an_unfinished_frame_keep_a_slow_connection_live() {
        use tokio::io::AsyncReadExt;

        let (_folder, service, keys) = known_computer();
        let open = |host| {
            let mut service = service.lock().unwrap();
            let (id, close) = service.accept([10, 0, 0, host].into()).unwrap();
            let (out, _reply) = Outbox::recorded();
            service.attach(id, keys.id().signer, out).unwrap();
            (id, close)
        };
        let (peer, slow_socket) = open(1);
        let (_, silent_socket) = open(2);
        for host in 3..=32 {
            open(host);
        }

        let guard = PeerGuard {
            service: service.clone(),
            peer,
        };
        let (mut send, stream) = tokio::io::duplex(16);
        let mut reader = ProgressReader {
            peer: &guard,
            stream,
            next_update: Instant::now(),
        };
        advance(wire::HEARTBEAT * 2).await;
        send.write_u8(0).await.unwrap();
        reader.read_u8().await.unwrap();

        advance(wire::HEARTBEAT).await;
        open(33);
        assert!(slow_socket.has_changed().is_ok());
        assert!(silent_socket.has_changed().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_is_read_then_a_known_device_waits_with_the_service_unlocked() {
        let (_folder, service, keys) = known_computer();
        let (peer, _close) = service
            .lock()
            .unwrap()
            .accept([10, 0, 0, 1].into())
            .unwrap();
        let (out, mut reply) = Outbox::recorded();
        let access = service
            .lock()
            .unwrap()
            .attach(peer, keys.id().signer, out)
            .unwrap();
        assert_eq!(access.role(), essorun_connection::Role::Device);
        let (mut send, read) = tokio::io::duplex(4096);
        let guard = PeerGuard {
            service: service.clone(),
            peer,
        };
        let signer = keys.id().signer;
        let memory = service.lock().unwrap().frame_memory.clone();
        let task = tokio::spawn(async move {
            read_messages(&guard, Reader::new(read), true, signer, &memory).await
        });
        let pong = [0, 0, 0, 1, Kind::Pong as u8];
        let presence = Frame::empty(Kind::Presence);
        for _ in 0..255 {
            send.write_all(&pong).await.unwrap();
        }
        write(&mut send, &presence).await.unwrap();
        sleep(std::time::Duration::from_millis(1)).await;
        assert_eq!(reply().unwrap().kind, Kind::Data);
        for _ in 0..16 {
            send.write_all(&pong).await.unwrap();
        }
        write(&mut send, &presence).await.unwrap();
        sleep(std::time::Duration::from_millis(1)).await;
        assert!(reply().is_none());
        assert!(service.try_lock().unwrap().read_state(peer).is_some());
        advance(std::time::Duration::from_secs(1)).await;
        sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(reply().unwrap().kind, Kind::Data);
        task.abort();
        let _ = task.await;
    }
}
