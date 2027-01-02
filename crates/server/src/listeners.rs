//! All network addresses of the server. One that is missing or fails is tried
//! again, and the others go on.

use std::{
    future::poll_fn,
    io,
    net::SocketAddr,
    task::{Context, Poll},
};

use tokio::{
    net::{TcpListener, TcpSocket, TcpStream},
    time::{Instant, sleep_until},
};

use crate::{limits, log};

enum State {
    /// The address is not there or the port is in use.
    Missing { retry: Instant },
    /// The port is reserved. Nothing can connect before there is a server key.
    Reserved(TcpSocket),
    Open {
        listener: TcpListener,
        /// Leave a failing listener alone until then.
        pause: Option<Instant>,
    },
}

struct Listener {
    /// Its place in the list, from 1. The log has this and not the address.
    number: usize,
    address: SocketAddr,
    state: State,
}

/// What the local commands need to know about one address.
#[derive(Clone, Copy)]
pub(crate) struct Listening {
    pub address: SocketAddr,
    pub open: bool,
}

pub(crate) struct Listeners {
    all: Vec<Listener>,
    has_key: bool,
    /// Starts with another listener each time, so that a busy one cannot keep
    /// the others waiting.
    next: usize,
}

impl Listeners {
    /// Reserves the addresses that are there. It fails when none is.
    pub fn reserve(addresses: &[SocketAddr]) -> io::Result<Self> {
        let mut all = Vec::with_capacity(addresses.len());
        let mut failed = None;
        for (at, &address) in addresses.iter().enumerate() {
            let number = at + 1;
            let (address, state) = match reserve(address) {
                Ok((socket, address)) => (address, State::Reserved(socket)),
                Err(error) => {
                    say_missing(number, &error);
                    failed = Some(error);
                    (address, missing())
                }
            };
            all.push(Listener {
                number,
                address,
                state,
            });
        }
        let this = Self {
            all,
            has_key: false,
            next: 0,
        };
        this.need_one(failed)
    }

    /// Opens what is reserved, once there is a server key. Before the server
    /// runs, it fails when no address opens.
    pub fn open(mut self) -> io::Result<Self> {
        let failed = self.key_is_there();
        self.need_one(failed)
    }

    fn need_one(self, failed: Option<io::Error>) -> io::Result<Self> {
        match failed {
            Some(error) if self.all.iter().all(Listener::is_missing) => Err(io::Error::new(
                error.kind(),
                format!("Could not listen on any private network address. {error}"),
            )),
            _ => Ok(self),
        }
    }

    /// Opens what is reserved, and from now on also what comes later.
    pub fn key_is_there(&mut self) -> Option<io::Error> {
        self.has_key = true;
        let mut failed = None;
        for one in &mut self.all {
            if !matches!(one.state, State::Reserved(_)) {
                continue;
            }
            let State::Reserved(socket) = std::mem::replace(&mut one.state, missing()) else {
                unreachable!("just checked");
            };
            if let Err(error) = one.open(socket) {
                say_missing(one.number, &error);
                failed = Some(error);
            }
        }
        failed
    }

    pub fn has_key(&self) -> bool {
        self.has_key
    }

    /// The first address is the one that the server names by itself.
    pub fn first(&self) -> SocketAddr {
        self.all[0].address
    }

    pub fn list(&self) -> Vec<Listening> {
        let show = |one: &Listener| Listening {
            address: one.address,
            open: matches!(one.state, State::Open { .. }),
        };
        self.all.iter().map(show).collect()
    }

    /// The next connection with the address it came to. Without `room` this
    /// only looks after missing addresses. It can be dropped at any time.
    pub async fn accept(&mut self, room: bool) -> (SocketAddr, TcpStream, SocketAddr) {
        loop {
            let now = Instant::now();
            for one in &mut self.all {
                one.look_again(now, self.has_key);
            }
            let wake = self.all.iter().filter_map(Listener::wakes).min();
            let (at, accepted) = tokio::select! {
                accepted = poll_fn(|cx| self.poll_accept(cx)), if room => accepted,
                () = sleep_until(wake.unwrap_or(now)), if wake.is_some() => continue,
                else => std::future::pending().await,
            };
            self.next = at + 1;
            let one = &mut self.all[at];
            match accepted {
                Ok((stream, peer)) => return (one.address, stream, peer),
                Err(error) => {
                    log(format_args!("TCP accept failed. {error}. Retrying."));
                    if let State::Open { pause, .. } = &mut one.state {
                        *pause = Some(Instant::now() + limits::ACCEPT_PAUSE);
                    }
                }
            }
        }
    }

    fn poll_accept(
        &self,
        cx: &mut Context<'_>,
    ) -> Poll<(usize, io::Result<(TcpStream, SocketAddr)>)> {
        for step in 0..self.all.len() {
            let at = (self.next + step) % self.all.len();
            if let State::Open {
                listener,
                pause: None,
            } = &self.all[at].state
                && let Poll::Ready(accepted) = listener.poll_accept(cx)
            {
                return Poll::Ready((at, accepted));
            }
        }
        Poll::Pending
    }
}

impl Listener {
    fn is_missing(&self) -> bool {
        matches!(self.state, State::Missing { .. })
    }

    fn wakes(&self) -> Option<Instant> {
        match self.state {
            State::Missing { retry } => Some(retry),
            State::Reserved(_) => None,
            State::Open { pause, .. } => pause,
        }
    }

    fn open(&mut self, socket: TcpSocket) -> io::Result<()> {
        let listener = socket.listen(1024)?;
        self.state = State::Open {
            listener,
            pause: None,
        };
        log(format_args!("Server listening on address {}.", self.number));
        Ok(())
    }

    fn look_again(&mut self, now: Instant, has_key: bool) {
        match &mut self.state {
            State::Missing { retry } if *retry <= now => {
                // The log already says that this address is missing.
                *retry = now + limits::LISTEN_RETRY;
                let Ok((socket, _)) = reserve(self.address) else {
                    return;
                };
                if has_key {
                    let _ = self.open(socket);
                } else {
                    self.state = State::Reserved(socket);
                }
            }
            State::Open { pause, .. } if pause.is_some_and(|until| until <= now) => *pause = None,
            _ => {}
        }
    }
}

fn missing() -> State {
    State::Missing {
        retry: Instant::now() + limits::LISTEN_RETRY,
    }
}

fn say_missing(number: usize, error: &io::Error) {
    log(format_args!(
        "Could not listen on address {number}. {error}. The server tries again while it runs."
    ));
}

/// A bound socket keeps the port for this server. It takes no connection.
fn reserve(address: SocketAddr) -> io::Result<(TcpSocket, SocketAddr)> {
    let socket = if address.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.set_reuseaddr(true)?;
    // Each accepted connection takes over these two.
    socket.set_recv_buffer_size(limits::SOCKET_BUFFER)?;
    socket.set_send_buffer_size(limits::SOCKET_BUFFER)?;
    socket.bind(address)?;
    let address = socket.local_addr()?;
    Ok((socket, address))
}
