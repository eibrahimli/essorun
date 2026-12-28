use std::{
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};

use essorun_connection::{
    Error, Frame, Kind, News, Problem, Reader, State, limits as wire, login, write,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::{Instant, sleep, timeout},
};

use crate::{Shared, limits, service::Access};

struct Pending {
    frame: Frame,
    _bytes: OwnedSemaphorePermit,
    _page: Option<OwnedSemaphorePermit>,
    expires: Option<Instant>,
}

pub(crate) struct Outbox {
    control: mpsc::Sender<Pending>,
    replies: mpsc::Sender<Pending>,
    control_bytes: Arc<Semaphore>,
    reply_bytes: Arc<Semaphore>,
    page: Arc<Semaphore>,
    news: Arc<PendingNews>,
    close: watch::Sender<Vec<[u8; 16]>>,
}

struct Inbox {
    control: mpsc::Receiver<Pending>,
    replies: mpsc::Receiver<Pending>,
    news: Arc<PendingNews>,
    close: watch::Receiver<Vec<[u8; 16]>>,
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
    fn new() -> (Self, Inbox) {
        let (control, control_rx) = mpsc::channel(limits::WAITING_FRAMES);
        let (replies, reply_rx) = mpsc::channel(limits::REPLY_FRAMES);
        let (close, close_rx) = watch::channel(Vec::new());
        let news = Arc::new(PendingNews::default());
        (
            Self {
                control,
                replies,
                news: news.clone(),
                close,
                control_bytes: Arc::new(Semaphore::new(limits::CONTROL_BYTES)),
                reply_bytes: Arc::new(Semaphore::new(limits::REPLY_BYTES)),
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

    pub fn finish_routes(&self, tokens: Vec<[u8; 16]>) {
        self.close.send_replace(tokens);
    }

    pub fn mark(&self, frame: Frame) -> Result<(), Problem> {
        let result = self
            .news
            .marks
            .lock()
            .unwrap()
            .mark(frame)
            .map_err(|_| Problem::Busy)?;
        debug_assert!(result.is_none());
        self.news.changed.notify_one();
        Ok(())
    }

    pub fn send(&self, frame: Frame, bulk: bool) -> Result<(), Problem> {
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
                    .map_err(|_| Problem::Busy)?,
            )
        } else {
            None
        };
        let bytes = allowance
            .clone()
            .try_acquire_many_owned(frame.wire_len() as u32)
            .map_err(|_| Problem::Busy)?;
        let expires =
            (frame.kind == Kind::ForwardCommand).then(|| Instant::now() + limits::COMMAND_LIFE);
        queue
            .try_send(Pending {
                frame,
                expires,
                _bytes: bytes,
                _page: page,
            })
            .map_err(|_| Problem::Busy)
    }
}

pub(crate) async fn serve(
    service: Shared,
    stream: TcpStream,
    peer: u64,
    mut tentative: watch::Receiver<()>,
    test_relay: Option<SocketAddr>,
) {
    let guard = PeerGuard { service, peer };
    tokio::select! {
        biased;
        _ = tentative.changed() => {}
        _ = talk(&guard, stream, test_relay) => {}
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

async fn talk(
    guard: &PeerGuard,
    stream: TcpStream,
    test_relay: Option<SocketAddr>,
) -> Result<(), Error> {
    stream.set_nodelay(true)?;
    let called = test_relay.unwrap_or(stream.local_addr()?);
    let (read, mut send) = stream.into_split();
    let mut read = Reader::new(read);
    let access = timeout(wire::LOGIN, async {
        let challenge = login::challenge()?;
        let mut greeting = login::VERSION.to_be_bytes().to_vec();
        greeting.extend_from_slice(&challenge);
        write(&mut send, &Frame::new(Kind::Challenge, greeting)).await?;
        let proof = read.read(State::Small).await?;
        if proof.kind != Kind::Proof || proof.body.len() != 98 {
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
        let verified = login::check(proof, &challenge, version, called);
        let pause = guard
            .service
            .lock()
            .unwrap()
            .proof_delay(guard.peer, verified.as_ref().ok().copied());
        let Some(pause) = pause else {
            return Err(Error::Invalid);
        };
        if !pause.is_zero() {
            sleep(pause).await;
        }
        let signer = verified?;
        let (out, inbox) = Outbox::new();
        let access = guard
            .service
            .lock()
            .unwrap()
            .attach(guard.peer, signer, out)
            .map_err(|_| Error::Invalid)?;
        Ok::<_, Error>((access, inbox))
    })
    .await
    .map_err(|_| Error::Timeout)??;
    let (access, inbox) = access;
    let Inbox {
        control,
        replies,
        news,
        mut close,
    } = inbox;
    let receive = read_messages(guard, read);
    let partial = AtomicBool::new(false);
    let mut output = FencedWriter {
        peer: guard,
        stream: send,
        partial: &partial,
    };
    let result = tokio::select! {
        biased;
        _ = close.changed() => Ok(()),
        result = receive => result,
        result = write_messages(&mut output, access, control, replies, news, &partial) => result,
    };
    // These notices contain only the old device's own route tags. Once fenced,
    // a socket can send them only if doing so would begin at a frame boundary.
    let tokens = close.borrow().clone();
    if !tokens.is_empty() && !partial.load(Ordering::Relaxed) {
        let _ = timeout(wire::PROGRESS, async {
            for token in tokens {
                write(
                    &mut output.stream,
                    &Frame::new(Kind::ForwardAnswer, token.to_vec()),
                )
                .await?;
            }
            Ok::<_, Error>(())
        })
        .await;
    }
    result
}

async fn read_messages(
    guard: &PeerGuard,
    mut reader: Reader<impl AsyncRead + Unpin>,
) -> Result<(), Error> {
    loop {
        let state = guard
            .service
            .lock()
            .unwrap()
            .read_state(guard.peer)
            .ok_or(Error::Invalid)?;
        let frame = reader.read(state).await?;
        if !guard.service.lock().unwrap().handle(guard.peer, frame) {
            return Ok(());
        }
        // A peer that always has another frame ready must still let its writer run.
        tokio::task::yield_now().await;
    }
}

// Even on a multi-thread runtime, a nonblocking socket write and a change of
// roles take the same lock. Bytes already accepted by TCP cannot be recalled.
struct FencedWriter<'a, W> {
    peer: &'a PeerGuard,
    stream: W,
    partial: &'a AtomicBool,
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
        let result = Pin::new(&mut this.stream).poll_write(cx, bytes);
        if matches!(result, Poll::Ready(Ok(n)) if n > 0) {
            this.partial.store(true, Ordering::Relaxed);
        }
        result
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

async fn write_messages(
    mut stream: impl AsyncWrite + Unpin,
    access: Access,
    mut control: mpsc::Receiver<Pending>,
    mut replies: mpsc::Receiver<Pending>,
    news: Arc<PendingNews>,
    partial: &AtomicBool,
) -> Result<(), Error> {
    write(
        &mut stream,
        &Frame::new(Kind::Identity, vec![access.role() as u8]),
    )
    .await?;
    partial.store(false, Ordering::Relaxed);
    loop {
        let next = tokio::select! {
            biased;
            frame = replies.recv() => frame,
            frame = control.recv() => frame,
            frame = news.next() => {
                write(&mut stream, &frame).await?;
                partial.store(false, Ordering::Relaxed);
                continue;
            }
            _ = sleep(wire::HEARTBEAT) => {
                write(&mut stream, &Frame::empty(Kind::Ping)).await?;
                partial.store(false, Ordering::Relaxed);
                continue;
            }
        };
        let Some(next) = next else {
            return Ok(());
        };
        if next
            .expires
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            continue;
        }
        // Progress on this byte stream counts as a sign of life. The other
        // direction keeps reading and writing its own heartbeat independently.
        write(&mut stream, &next.frame).await?;
        partial.store(false, Ordering::Relaxed);
        drop(next);
        tokio::task::yield_now().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_expired_command_is_not_written() {
        let (out, mut inbox) = Outbox::new();
        out.send(Frame::new(Kind::ForwardCommand, vec![1]), false)
            .unwrap();
        let mut pending = inbox.control.try_recv().unwrap();
        pending.expires = Some(Instant::now() - limits::COMMAND_LIFE);
        assert!(out.control.try_send(pending).is_ok());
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
                &AtomicBool::new(false),
            )
            .await
        });
        let mut read = Reader::new(read);
        assert_eq!(read.read(State::Small).await.unwrap().kind, Kind::Identity);
        assert_eq!(read.read(State::Small).await.unwrap().body, [2]);
        write.abort();
        let _ = write.await;
    }
}

#[cfg(test)]
mod reply_tests {
    use super::*;

    #[test]
    fn replies_have_space_when_forwarding_is_full() {
        let (out, _inbox) = Outbox::new();
        let fixed = Frame::empty(Kind::ForwardCommand).wire_len();
        let first = wire::COMMAND - 1;
        let second = limits::CONTROL_BYTES - first - 2 * fixed;
        for size in [first, second] {
            out.send(Frame::new(Kind::ForwardCommand, vec![0; size]), false)
                .unwrap();
        }
        assert!(out.send(Frame::empty(Kind::ForwardCommand), false).is_err());
        out.send(Frame::empty(Kind::Ok), false).unwrap();

        let (out, _inbox) = Outbox::new();
        for _ in 0..limits::WAITING_FRAMES {
            out.send(Frame::empty(Kind::ForwardCommand), false).unwrap();
        }
        out.send(Frame::problem(Problem::Busy), false).unwrap();
    }
}

#[cfg(test)]
impl Outbox {
    pub(crate) fn recorded() -> (Self, impl FnMut() -> Option<Frame>) {
        let (out, mut inbox) = Self::new();
        (out, move || inbox.take_reply())
    }
}

#[cfg(test)]
impl Inbox {
    fn take_reply(&mut self) -> Option<Frame> {
        self.replies.try_recv().ok().map(|pending| pending.frame)
    }
}
