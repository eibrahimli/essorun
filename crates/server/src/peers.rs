use std::{
    io,
    net::IpAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use essorun_connection::{
    Error, Frame, Kind, Problem, Reader, State, limits as wire, login, write,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch},
    time::{Instant, sleep, timeout, timeout_at},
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
    bulk: mpsc::Sender<Pending>,
    control_bytes: Arc<Semaphore>,
    bulk_bytes: Arc<Semaphore>,
    page: Arc<Semaphore>,
    _close: watch::Sender<()>,
}

struct Inbox {
    control: mpsc::Receiver<Pending>,
    bulk: mpsc::Receiver<Pending>,
    close: watch::Receiver<()>,
}

impl Outbox {
    fn new() -> (Self, Inbox) {
        let (control, control_rx) = mpsc::channel(limits::WAITING_FRAMES);
        let (bulk, bulk_rx) = mpsc::channel(1);
        let (close, close_rx) = watch::channel(());
        (
            Self {
                control,
                bulk,
                _close: close,
                control_bytes: Arc::new(Semaphore::new(limits::CONTROL_BYTES)),
                bulk_bytes: Arc::new(Semaphore::new(limits::BULK_BYTES)),
                page: Arc::new(Semaphore::new(1)),
            },
            Inbox {
                control: control_rx,
                bulk: bulk_rx,
                close: close_rx,
            },
        )
    }

    pub fn send(&self, frame: Frame, bulk: bool) -> Result<(), Problem> {
        let (queue, allowance, page) = if bulk {
            (
                &self.bulk,
                &self.bulk_bytes,
                Some(
                    self.page
                        .clone()
                        .try_acquire_owned()
                        .map_err(|_| Problem::Busy)?,
                ),
            )
        } else {
            (&self.control, &self.control_bytes, None)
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

pub(crate) async fn serve(service: Shared, stream: TcpStream, address: IpAddr, peer: u64) {
    let guard = PeerGuard { service, peer };
    let _ = talk(&guard, stream, address).await;
}

struct PeerGuard {
    service: Shared,
    peer: u64,
}

impl Drop for PeerGuard {
    fn drop(&mut self) {
        self.service.lock().unwrap().disconnect(self.peer);
    }
}

async fn talk(guard: &PeerGuard, stream: TcpStream, address: IpAddr) -> Result<(), Error> {
    stream.set_nodelay(true)?;
    let called = stream.local_addr()?;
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
        let signer = login::signer(proof)?;
        let pause = guard
            .service
            .lock()
            .unwrap()
            .proof_delay(signer, address, guard.peer);
        let Some(pause) = pause else {
            return Err(Error::Invalid);
        };
        if !pause.is_zero() {
            sleep(pause).await;
        }
        login::check(proof, &challenge, version, called)?;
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
        bulk,
        mut close,
    } = inbox;
    let receive = read_messages(guard, read);
    let output = FencedWriter {
        peer: guard,
        stream: send,
    };
    let send = write_messages(output, access, control, bulk);
    tokio::select! {
        biased;
        _ = close.changed() => Ok(()),
        result = receive => result,
        result = send => result,
    }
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
        let frame = timeout(wire::IDLE, reader.read(state))
            .await
            .map_err(|_| Error::Timeout)??;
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
}

impl<W: AsyncWrite + Unpin> AsyncWrite for FencedWriter<'_, W> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let service = this.peer.service.lock().unwrap();
        if service.read_state(this.peer.peer).is_none() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Pin::new(&mut this.stream).poll_write(cx, bytes)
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
    mut bulk: mpsc::Receiver<Pending>,
) -> Result<(), Error> {
    send(
        &mut stream,
        &Frame::new(Kind::Identity, vec![access.role() as u8]),
    )
    .await?;
    loop {
        let next = tokio::select! {
            biased;
            frame = control.recv() => frame,
            frame = bulk.recv() => frame,
            _ = sleep(wire::HEARTBEAT) => {
                send(&mut stream, &Frame::empty(Kind::Ping)).await?;
                continue;
            }
        };
        let Some(next) = next else {
            return Ok(());
        };
        if let Some(deadline) = next.expires {
            if Instant::now() >= deadline {
                continue;
            }
            timeout_at(deadline, send(&mut stream, &next.frame))
                .await
                .map_err(|_| Error::Timeout)??;
        } else {
            send(&mut stream, &next.frame).await?;
        }
        drop(next);
        tokio::task::yield_now().await;
    }
}

async fn send(stream: &mut (impl AsyncWrite + Unpin), frame: &Frame) -> Result<(), Error> {
    timeout(wire::WRITE, write(stream, frame))
        .await
        .map_err(|_| Error::Timeout)?
}
