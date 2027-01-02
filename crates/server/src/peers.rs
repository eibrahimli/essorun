use std::{
    collections::HashMap,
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
    sync::{AcquireError, Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch},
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
    _bytes: Option<OwnedSemaphorePermit>,
    _room: Option<Room>,
    _page: Option<OwnedSemaphorePermit>,
}

pub(crate) struct Outbox {
    control: mpsc::Sender<Pending>,
    replies: mpsc::Sender<Pending>,
    reply_bytes: Arc<Semaphore>,
    share: Arc<Share>,
    page: Arc<Semaphore>,
    news: Arc<PendingNews>,
    _close: watch::Sender<()>,
}

/// What has no room for a message.
#[derive(Debug)]
pub(crate) enum Full {
    /// Others fill the common room.
    Room,
    /// This key already holds as much as one key may.
    Share,
    /// This connection already has enough to read.
    Queue,
}

impl From<Full> for Problem {
    fn from(_: Full) -> Self {
        Self::Busy
    }
}

/// Room for large messages in one direction. Every key has a small part of its
/// own that nobody else can take, and a limited share of the common room.
struct Rooms {
    common: Arc<Semaphore>,
    own: usize,
    most: usize,
    shares: Mutex<HashMap<Signer, Weak<Share>>>,
}

struct Share {
    own_size: usize,
    own: Arc<Semaphore>,
    most: Arc<Semaphore>,
    common: Arc<Semaphore>,
}

/// What one message holds. The key's share lives as long as its messages.
pub(crate) struct Room {
    _share: Arc<Share>,
    _bytes: OwnedSemaphorePermit,
    common: Option<OwnedSemaphorePermit>,
}

impl Rooms {
    fn new(common: usize, own: usize, most: usize) -> Self {
        Self {
            common: Arc::new(Semaphore::new(common)),
            own,
            most,
            shares: Mutex::default(),
        }
    }

    fn share(&self, signer: Signer) -> Arc<Share> {
        let mut shares = self.shares.lock().unwrap();
        shares.retain(|_, share| share.strong_count() > 0);
        shares
            .get(&signer)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let share = Arc::new(Share {
                    own_size: self.own,
                    own: Arc::new(Semaphore::new(self.own)),
                    most: Arc::new(Semaphore::new(self.most)),
                    common: self.common.clone(),
                });
                shares.insert(signer, Arc::downgrade(&share));
                share
            })
    }
}

impl Share {
    fn room(
        self: &Arc<Self>,
        bytes: OwnedSemaphorePermit,
        common: Option<OwnedSemaphorePermit>,
    ) -> Room {
        Room {
            _share: self.clone(),
            _bytes: bytes,
            common,
        }
    }

    fn try_take(self: &Arc<Self>, bytes: usize) -> Result<Room, Full> {
        let bytes = u32::try_from(bytes).map_err(|_| Full::Share)?;
        if let Ok(own) = self.own.clone().try_acquire_many_owned(bytes) {
            return Ok(self.room(own, None));
        }
        let most = self.most.clone().try_acquire_many_owned(bytes);
        let most = most.map_err(|_| Full::Share)?;
        let common = self.common.clone().try_acquire_many_owned(bytes);
        let common = common.map_err(|_| Full::Room)?;
        Ok(self.room(most, Some(common)))
    }

    /// Waits for the own part and for the common room at once.
    async fn take(self: &Arc<Self>, size: usize) -> Result<Room, AcquireError> {
        let bytes = size as u32;
        let common = async {
            // Only what fits the key's share may stand in the common queue.
            let most = self.most.clone().acquire_many_owned(bytes).await?;
            let common = self.common.clone().acquire_many_owned(bytes).await?;
            Ok(self.room(most, Some(common)))
        };
        tokio::select! {
            biased;
            own = self.own.clone().acquire_many_owned(bytes), if size <= self.own_size => {
                Ok(self.room(own?, None))
            }
            room = common => room,
        }
    }

    /// Short replies are free. The queues bound their number.
    fn pay(self: &Arc<Self>, frame: &mut Frame, free: bool) -> Result<Option<Room>, Full> {
        // A page that grew while it was made can hold twice its size.
        frame.body.shrink_to_fit();
        let bytes = frame.wire_len();
        if free && bytes <= limits::UNGUARDED_OUTGOING_BYTES {
            return Ok(None);
        }
        self.try_take(bytes).map(Some)
    }
}

pub(crate) struct FrameMemory {
    incoming: Rooms,
    outgoing: Rooms,
}

impl FrameMemory {
    pub fn new() -> Self {
        Self {
            incoming: Rooms::new(
                limits::MEMBER_BODY_BYTES,
                limits::OWN_BODY_BYTES,
                limits::MEMBER_BYTES_PER_SIGNER,
            ),
            outgoing: Rooms::new(
                limits::OUTGOING_BODY_BYTES,
                limits::OWN_OUTGOING_BYTES,
                limits::OUTGOING_BYTES_PER_SIGNER,
            ),
        }
    }

    fn outbox(&self, signer: Signer) -> (Outbox, Inbox) {
        Outbox::new(self.outgoing.share(signer))
    }

    async fn reserve(&self, signer: Signer, bytes: usize) -> Result<Option<Room>, Error> {
        if bytes <= limits::UNGUARDED_BODY_BYTES {
            return Ok(None);
        }
        let share = self.incoming.share(signer);
        match timeout(limits::LARGE_BODY_WAIT, share.take(bytes)).await {
            Ok(room) => room.map(Some).map_err(|_| Error::Invalid),
            Err(_) => Err(Error::Timeout),
        }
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
    fn new(share: Arc<Share>) -> (Self, Inbox) {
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
                reply_bytes: Arc::new(Semaphore::new(limits::REPLY_BYTES)),
                share,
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

    /// The reader of a message pays for it with its own share.
    pub fn send(&self, mut frame: Frame, bulk: bool) -> Result<(), Full> {
        let forwarded = frame.kind == Kind::ForwardAnswer && !is_reply(&frame);
        let room = self.share.pay(&mut frame, !forwarded)?;
        self.queue(frame, bulk, room)
    }

    /// The sender of a command pays for it, so that nobody can fill the
    /// machine's queue for others. A body that came in through the sender's own
    /// part can stay in it until the machine has it.
    pub fn forward(&self, mut frame: Frame, from: &Self, held: Option<Room>) -> Result<(), Full> {
        let room = match from.share.pay(&mut frame, false) {
            Err(error) => Some(held.filter(|room| room.common.is_none()).ok_or(error)?),
            Ok(room) => room,
        };
        self.queue(frame, false, room)
    }

    fn queue(&self, frame: Frame, bulk: bool, room: Option<Room>) -> Result<(), Full> {
        let reply = is_reply(&frame);
        let take = |from: &Arc<Semaphore>, count| {
            let taken = from.clone().try_acquire_many_owned(count);
            taken.map(Some).map_err(|_| Full::Queue)
        };
        let (queue, bytes) = if reply {
            let bytes = take(&self.reply_bytes, frame.wire_len() as u32)?;
            (&self.replies, bytes)
        } else {
            (&self.control, None)
        };
        let page = if reply && bulk {
            take(&self.page, 1)?
        } else {
            None
        };
        let pending = Pending {
            frame,
            _bytes: bytes,
            _room: room,
            _page: page,
        };
        queue.try_send(pending).map_err(|_| Full::Queue)
    }
}

/// The word that a route ended goes ahead like a reply.
fn is_reply(frame: &Frame) -> bool {
    frame.kind.is_reply() || (frame.kind == Kind::ForwardAnswer && frame.body.len() == 16)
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
        let open = guard
            .service
            .lock()
            .unwrap()
            .handle_held(guard.peer, frame, held);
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
        let Some(next) = next else {
            return Ok(());
        };
        // Progress on this byte stream counts as a sign of life. The other
        // direction keeps reading and writing its own heartbeat independently.
        timeout(
            wire::frame_time(next.frame.wire_len() - 4).min(limits::LARGE_BODY_LIFE),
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
            incoming: Rooms::new(3 * size, 0, 2 * size),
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
        assert_eq!(memory.incoming.common.available_permits(), 0);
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
        assert_eq!(memory.incoming.common.available_permits(), 3 * size);
    }

    #[tokio::test(start_paused = true)]
    async fn two_waiters_for_bytes_and_more_for_their_signer_leave_room_for_another_signer() {
        let size = limits::UNGUARDED_BODY_BYTES + 1;
        let memory = FrameMemory {
            incoming: Rooms::new(5 * size, 0, 4 * size),
            ..FrameMemory::new()
        };
        let first = SigningKey::random().signer();
        let second = SigningKey::random().signer();
        let occupied = memory
            .incoming
            .common
            .clone()
            .acquire_many_owned((5 * size) as u32)
            .await
            .unwrap();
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
        assert_eq!(memory.incoming.common.available_permits(), 0);
        assert!(timeout(Duration::ZERO, &mut c).await.is_err());
        assert!(timeout(Duration::ZERO, &mut d).await.is_err());
        drop((a, b, other));
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_for_one_signer_and_for_bytes_uses_one_deadline() {
        let size = limits::UNGUARDED_BODY_BYTES + 1;
        let memory = FrameMemory {
            incoming: Rooms::new(2 * size, 0, 2 * size),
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
        assert_eq!(memory.incoming.common.available_permits(), size);
        drop(b);
    }

    /// The bytes of its own part and of its share that a key has left.
    fn free_of(memory: &FrameMemory, signer: Signer) -> [usize; 2] {
        let share = memory.incoming.share(signer);
        [&share.own, &share.most].map(|bytes| bytes.available_permits())
    }

    const ALL: [usize; 2] = [limits::OWN_BODY_BYTES, limits::MEMBER_BYTES_PER_SIGNER];

    #[tokio::test(start_paused = true)]
    async fn a_full_common_room_leaves_each_key_its_own_part() {
        let memory = FrameMemory::new();
        let most = limits::MEMBER_BYTES_PER_SIGNER;
        let mut hostile = Vec::new();
        for size in [most, limits::MEMBER_BODY_BYTES - most] {
            let signer = SigningKey::random().signer();
            hostile.push(memory.reserve(signer, size).await.unwrap().unwrap());
        }
        assert_eq!(memory.left()[0], 0);
        let owner = SigningKey::random().signer();
        let piece = limits::OWN_BODY_BYTES - 1;
        let first = timeout(Duration::ZERO, memory.reserve(owner, piece))
            .await
            .unwrap()
            .unwrap();
        // The next one waits for the first, and not for the common room.
        let mut second = std::pin::pin!(memory.reserve(owner, piece));
        assert!(timeout(Duration::from_secs(1), &mut second).await.is_err());
        drop(first);
        drop(second.await.unwrap().unwrap());
        assert_eq!(free_of(&memory, owner), ALL);
        // A larger one never fits the own part, and waits only so long.
        let began = Instant::now();
        let large = memory.reserve(owner, limits::OWN_BODY_BYTES + 1).await;
        assert!(matches!(large, Err(Error::Timeout)));
        assert_eq!(began.elapsed(), limits::LARGE_BODY_WAIT);
        drop(hostile);
        assert_eq!(memory.left()[0], limits::MEMBER_BODY_BYTES);
    }

    #[tokio::test]
    async fn cutting_a_large_read_releases_its_room() {
        for size in [limits::UNGUARDED_BODY_BYTES, limits::OWN_BODY_BYTES].map(|size| size + 1) {
            let memory = FrameMemory::new();
            let signer = SigningKey::random().signer();
            let (mut writer, stream) = tokio::io::duplex(16);
            let mut reader = Reader::with_frame_timeout(stream);
            writer.write_u32((size + 1) as u32).await.unwrap();
            writer.write_u8(Kind::Entry as u8).await.unwrap();
            {
                let mut read = std::pin::pin!(reader.read_guarded(
                    State::Member,
                    limits::LARGE_BODY_LIFE,
                    async |bytes| memory.reserve(signer, bytes).await,
                ));
                assert!(timeout(Duration::ZERO, &mut read).await.is_err());
                let held =
                    ALL.iter().sum::<usize>() - free_of(&memory, signer).iter().sum::<usize>();
                assert_eq!(held, size);
                drop(writer);
                assert!(matches!(read.await, Err(Error::Io(_))));
            }
            assert_eq!(free_of(&memory, signer), ALL);
            assert_eq!(memory.left()[0], limits::MEMBER_BODY_BYTES);
        }
    }

    /// Sends a body of this size in steps of one second.
    async fn arrives_at(rate: usize, kind: Kind, size: usize) -> Result<Duration, Error> {
        let (mut writer, stream) = tokio::io::duplex(16 * 1024);
        let mut reader = Reader::with_frame_timeout(stream);
        tokio::spawn(async move {
            writer.write_u32((size + 1) as u32).await.unwrap();
            writer.write_u8(kind as u8).await.unwrap();
            let chunk = vec![7; rate];
            for start in (0..size).step_by(rate) {
                sleep(Duration::from_secs(1)).await;
                let part = &chunk[..(size - start).min(rate)];
                if writer.write_all(part).await.is_err() {
                    return;
                }
            }
            std::future::pending::<()>().await;
        });
        let memory = FrameMemory::new();
        let signer = SigningKey::random().signer();
        let began = Instant::now();
        let read = reader
            .read_guarded(State::Member, limits::LARGE_BODY_LIFE, async |bytes| {
                memory.reserve(signer, bytes).await
            })
            .await;
        let read = read.map(|(frame, _held)| {
            assert_eq!(frame.body.len(), size);
            assert_eq!(frame.body.last(), Some(&7));
        });
        assert_eq!(free_of(&memory, signer), ALL);
        assert_eq!(memory.left()[0], limits::MEMBER_BODY_BYTES);
        read.map(|()| began.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_piece_and_the_largest_entry_arrive_at_eight_kib_a_second() {
        let slow = 8 * 1024;
        let piece = arrives_at(slow, Kind::Command, 1_400_000).await.unwrap();
        assert!(piece > Duration::from_secs(170), "{piece:?}");
        arrives_at(slow, Kind::Entry, wire::ENTRY).await.unwrap();
        // The very largest command needs a better line.
        let all = wire::COMMAND - 1;
        arrives_at(32 * 1024, Kind::Command, all).await.unwrap();
        let late = arrives_at(slow, Kind::Command, all).await;
        assert!(matches!(late, Err(Error::Timeout)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_large_body_has_an_absolute_read_deadline() {
        // A byte in each ten seconds would keep the room for ever.
        for (size, limit) in [(1024 * 1024, 149), (wire::COMMAND - 1, 600)] {
            let (mut writer, stream) = tokio::io::duplex(16);
            let mut reader = Reader::with_frame_timeout(stream);
            let mut header = (size as u32 + 1).to_be_bytes().to_vec();
            header.push(Kind::Command as u8);
            writer.write_all(&header).await.unwrap();
            tokio::spawn(async move {
                while writer.write_all(&[0]).await.is_ok() {
                    sleep(Duration::from_secs(10)).await;
                }
            });
            let memory = FrameMemory::new();
            let signer = SigningKey::random().signer();
            let began = Instant::now();
            let read = reader
                .read_guarded(State::Member, limits::LARGE_BODY_LIFE, async |bytes| {
                    memory.reserve(signer, bytes).await
                })
                .await;
            assert!(matches!(read, Err(Error::Timeout)));
            assert!(began.elapsed() <= Duration::from_secs(limit));
            assert_eq!(free_of(&memory, signer), ALL);
            assert_eq!(memory.left()[0], limits::MEMBER_BODY_BYTES);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_reader_that_takes_a_little_cannot_hold_an_answer_for_ever() {
        let (out, inbox) = FrameMemory::new().outbox(SigningKey::random().signer());
        out.send(
            Frame::new(Kind::ForwardAnswer, vec![1; wire::COMMAND - 1]),
            false,
        )
        .unwrap();
        let (send, mut line) = tokio::io::duplex(128);
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut some = [0; 128];
            while matches!(line.read(&mut some).await, Ok(1..)) {
                sleep(Duration::from_secs(10)).await;
            }
        });
        let began = Instant::now();
        let ended = write_messages(
            send,
            Access::Unknown,
            inbox.control,
            inbox.replies,
            inbox.news,
            None,
        )
        .await;
        assert!(matches!(ended, Err(Error::Timeout)));
        assert!(began.elapsed() < limits::LARGE_BODY_LIFE + Duration::from_secs(20));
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
    async fn a_small_command_behind_a_slow_large_one_arrives_and_nothing_is_cut() {
        let (out, inbox) = FrameMemory::new().outbox(SigningKey::random().signer());
        let large = Frame::new(Kind::ForwardCommand, vec![1; 1_400_000]);
        let small = Frame::new(Kind::ForwardCommand, vec![2; 500]);
        let list = Frame::new(Kind::Data, vec![3; 2300]);
        out.send(large.clone(), false).unwrap();
        let (send, mut line) = tokio::io::duplex(4096);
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
        // 1.4 MB at 8 KiB a second need almost three minutes.
        let (mut far, near) = tokio::io::duplex(8 * 1024);
        let slow = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut bytes = [0; 8 * 1024];
            while let Ok(count @ 1..) = line.read(&mut bytes).await {
                sleep(Duration::from_secs_f64(count as f64 / 8192.0)).await;
                far.write_all(&bytes[..count]).await.unwrap();
            }
        });
        let mut read = Reader::new(near);
        assert_eq!(read.read(State::Small).await.unwrap().kind, Kind::Identity);
        let began = Instant::now();
        sleep(Duration::from_secs(1)).await;
        out.send(small.clone(), false).unwrap();
        out.send(list.clone(), false).unwrap();
        for expected in [large, list, small] {
            assert!(read.read(State::Member).await.unwrap() == expected);
        }
        assert!(began.elapsed() > Duration::from_secs(160));
        assert!(!write.is_finished());
        drop(out);
        write.await.unwrap().unwrap();
        slow.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_takes_nothing_is_cut_with_or_without_a_queue() {
        for waiting in [0, 1] {
            let (out, inbox) = FrameMemory::new().outbox(SigningKey::random().signer());
            for _ in 0..=waiting {
                out.send(Frame::new(Kind::ForwardCommand, vec![1; 5000]), false)
                    .unwrap();
            }
            let (send, _line) = tokio::io::duplex(128);
            let began = Instant::now();
            let ended = write_messages(
                send,
                Access::Unknown,
                inbox.control,
                inbox.replies,
                inbox.news,
                None,
            )
            .await;
            assert!(matches!(ended, Err(Error::Timeout)));
            assert_eq!(began.elapsed(), wire::PROGRESS);
        }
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
                Err(Full::Share) => refused += 1,
                Err(other) => panic!("a new outbox should be empty: {other:?}"),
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
        for _ in 0..limits::WAITING_FRAMES {
            out.send(Frame::empty(Kind::ForwardCommand), false).unwrap();
        }
        assert!(matches!(
            out.send(Frame::empty(Kind::ForwardCommand), false),
            Err(Full::Queue)
        ));
        out.send(Frame::problem(Problem::Busy), false).unwrap();
    }

    fn command(size: usize) -> Frame {
        Frame::new(Kind::ForwardCommand, vec![1; size])
    }

    #[tokio::test(start_paused = true)]
    async fn the_sender_of_a_command_pays_and_cannot_fill_the_machine_for_others() {
        let memory = FrameMemory::new();
        let [machine, hostile, owner] =
            [(); 3].map(|()| memory.outbox(SigningKey::random().signer()));
        let mut sent = 0;
        while machine
            .0
            .forward(command(5 * 1024 * 1024), &hostile.0, None)
            .is_ok()
        {
            sent += 1;
        }
        assert_eq!(sent, 4);
        machine
            .0
            .forward(command(1_400_000), &owner.0, None)
            .unwrap();
        let free = memory.left()[1];
        drop(hostile);
        // What waits for the machine still counts after the sender is gone.
        assert_eq!(memory.left()[1], free);
        drop(machine);
        assert_eq!(memory.left()[1], limits::OUTGOING_BODY_BYTES);
    }

    #[tokio::test(start_paused = true)]
    async fn with_a_full_way_out_a_command_waits_in_the_part_it_came_in() {
        let size = 1_400_000;
        let memory = FrameMemory {
            outgoing: Rooms::new(0, limits::OWN_OUTGOING_BYTES, size * 2),
            ..FrameMemory::new()
        };
        let signer = SigningKey::random().signer();
        let (sender, _inbox) = memory.outbox(signer);
        let (machine, mut commands) = memory.outbox(SigningKey::random().signer());
        let own = memory.reserve(signer, size).await.unwrap();
        machine.forward(command(size), &sender, own).unwrap();
        // The second came through the common room. It may not stay there.
        let common = memory.reserve(signer, size).await.unwrap();
        assert!(common.as_ref().unwrap().common.is_some());
        assert!(matches!(
            machine.forward(command(size), &sender, common),
            Err(Full::Room)
        ));
        assert_eq!(memory.left()[0], limits::MEMBER_BODY_BYTES);
        let own = || memory.incoming.share(signer).own.available_permits();
        assert_eq!(own(), limits::OWN_BODY_BYTES - size);
        drop(commands.control.recv().await.unwrap());
        assert_eq!(own(), limits::OWN_BODY_BYTES);
    }

    #[test]
    fn a_page_that_grew_counts_only_its_own_size() {
        let memory = FrameMemory {
            outgoing: Rooms::new(0, limits::OWN_OUTGOING_BYTES, 0),
            ..FrameMemory::new()
        };
        let (out, mut inbox) = memory.outbox(SigningKey::random().signer());
        let mut body = Vec::with_capacity(2 * limits::OWN_OUTGOING_BYTES);
        body.resize(limits::OWN_OUTGOING_BYTES - 5, 1);
        out.send(Frame::new(Kind::Data, body), true).unwrap();
        let body = inbox.take_reply().unwrap().body;
        assert!(body.capacity() <= limits::OWN_OUTGOING_BYTES);
    }

    #[test]
    fn outboxes_share_room_without_blocking_small_replies() {
        let size = limits::UNGUARDED_OUTGOING_BYTES;
        let memory = FrameMemory {
            outgoing: Rooms::new(size + 5, 0, size + 5),
            ..FrameMemory::new()
        };
        let (first, mut first_inbox) = memory.outbox(SigningKey::random().signer());
        let (second, mut second_inbox) = memory.outbox(SigningKey::random().signer());
        let page = Frame::new(Kind::Data, vec![0; size]);
        first.send(page.clone(), false).unwrap();
        assert!(matches!(second.send(page.clone(), true), Err(Full::Room)));
        second.send(Frame::empty(Kind::Ok), false).unwrap();
        let answer = Frame::new(Kind::ForwardAnswer, vec![0; size]);
        assert!(matches!(second.send(answer, false), Err(Full::Room)));
        assert_eq!(second_inbox.take_reply(), Some(Frame::empty(Kind::Ok)));
        assert_eq!(first_inbox.take_reply(), Some(page.clone()));
        second.send(page.clone(), true).unwrap();
        assert_eq!(second_inbox.take_reply(), Some(page));
        assert_eq!(memory.left()[1], size + 5);
    }
}

#[cfg(test)]
impl Outbox {
    pub(crate) fn recorded() -> (Self, impl FnMut() -> Option<Frame>) {
        Self::recorded_with_room(limits::OUTGOING_BODY_BYTES)
    }

    pub(crate) fn recorded_with_room(bytes: usize) -> (Self, impl FnMut() -> Option<Frame>) {
        let memory = FrameMemory {
            outgoing: Rooms::new(bytes, 0, limits::OUTGOING_BYTES_PER_SIGNER),
            ..FrameMemory::new()
        };
        let (out, mut inbox) = memory.outbox(essorun_core::keys::SigningKey::random().signer());
        (out, move || inbox.take_reply())
    }
}

#[cfg(test)]
impl FrameMemory {
    /// What is left of the two common rooms, in and out.
    pub(crate) fn left(&self) -> [usize; 2] {
        [&self.incoming, &self.outgoing].map(|rooms| rooms.common.available_permits())
    }

    pub(crate) fn recorded(
        &self,
        signer: Signer,
    ) -> (Outbox, impl FnMut() -> Option<Frame> + use<>) {
        let (out, mut inbox) = self.outbox(signer);
        let next = move || {
            // This peer also takes the forwarded messages.
            while inbox.control.try_recv().is_ok() {}
            inbox.take_reply()
        };
        (out, next)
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
