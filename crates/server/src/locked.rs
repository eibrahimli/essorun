use std::{
    collections::HashMap,
    io,
    net::IpAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use essorun_connection::{Error, Frame, Kind, door, login, write};
use essorun_core::address::{DoorKey, ServerKey};
use rustls::server::Acceptor;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    time::{Instant, timeout, timeout_at},
};
use tokio_rustls::{LazyConfigAcceptor, StartHandshake};

const OLD_GREETING_WAIT: Duration = Duration::from_secs(2);
const HELLO_TIME: Duration = Duration::from_secs(5);
const GREETING_WRITE_TIME: Duration = Duration::from_millis(300);
const HELLO_BYTES: usize = 8 * 1024;
const USED_TAGS: usize = 8192;
const USED_TAGS_PER_GROUP: usize = USED_TAGS / 8;
// A proof may first be used at the early edge of its window.
const KEEP_TAG_FOR: Duration = Duration::from_secs(2 * door::WINDOW as u64);

pub(crate) struct Identity {
    pub tls: Arc<rustls::ServerConfig>,
    pub public_key: Arc<[u8]>,
    pub pin: ServerKey,
}

impl Identity {
    pub fn from_private_key(key: &[u8]) -> io::Result<Self> {
        let (tls, public_key) = essorun_connection::tls::server_config(key)?;
        let pin = essorun_connection::tls::fingerprint(&public_key);
        Ok(Self {
            tls,
            public_key: public_key.into(),
            pin,
        })
    }
}

pub(crate) async fn hello(
    stream: TcpStream,
    legacy_greeting: bool,
) -> Result<Option<StartHandshake<FirstBytes>>, Error> {
    let start = Instant::now();
    let mut stream = stream;
    let mut first = [0];
    match timeout_at(start + OLD_GREETING_WAIT, stream.peek(&mut first)).await {
        Err(_) if legacy_greeting => {
            // Version 1 checks the version before using its challenge. There
            // is no plaintext proof reader, and this greeting opens no login.
            let mut greeting = [0; 34];
            greeting[..2].copy_from_slice(&login::VERSION.to_be_bytes());
            let _ = timeout(
                GREETING_WRITE_TIME,
                write(&mut stream, &Frame::new(Kind::Challenge, greeting.to_vec())),
            )
            .await;
            Ok(None)
        }
        Err(_) => Ok(None),
        Ok(Ok(1)) if first[0] == 22 => {
            let input = FirstBytes {
                stream,
                remaining: Some(HELLO_BYTES),
            };
            let accept = LazyConfigAcceptor::new(Acceptor::default(), input);
            let mut hello = timeout_at(start + HELLO_TIME, accept)
                .await
                .map_err(|_| Error::Timeout)??;
            hello.io.remaining = None;
            Ok(Some(hello))
        }
        Ok(Ok(_)) => Err(Error::Invalid),
        Ok(Err(error)) => Err(error.into()),
    }
}

// Bound bytes before configuration as well as time. Once the ClientHello
// is parsed, rustls can read the original stream with its normal bounds.
pub(crate) struct FirstBytes {
    stream: TcpStream,
    remaining: Option<usize>,
}

impl AsyncRead for FirstBytes {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let Some(left) = &mut this.remaining else {
            return Pin::new(&mut this.stream).poll_read(cx, output);
        };
        if *left == 0 {
            return Poll::Ready(Err(io::Error::other("The first TLS message is too long.")));
        }
        let mut bytes = [0; 1024];
        let len = bytes.len().min(*left).min(output.remaining());
        let mut limited = ReadBuf::new(&mut bytes[..len]);
        match Pin::new(&mut this.stream).poll_read(cx, &mut limited) {
            Poll::Ready(Ok(())) => {
                let bytes = limited.filled();
                *left -= bytes.len();
                output.put_slice(bytes);
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl AsyncWrite for FirstBytes {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

#[derive(Default)]
pub(crate) struct UsedDoors {
    tags: HashMap<[u8; 16], (u32, Instant, IpAddr)>,
    groups: HashMap<IpAddr, usize>,
    next_prune: Option<Instant>,
}

impl UsedDoors {
    pub fn check(&mut self, name: Option<&str>, key: &DoorKey, now: u32, group: IpAddr) -> bool {
        let Some((tag, until)) = name.and_then(|name| door::verify(name, key, now)) else {
            return false;
        };
        let elapsed = Instant::now();
        if self.next_prune.is_none_or(|next| elapsed >= next) {
            self.prune(now, elapsed);
        }
        if self.tags.len() == USED_TAGS
            || self.groups.get(&group).copied().unwrap_or(0) >= USED_TAGS_PER_GROUP
        {
            return false;
        }
        let std::collections::hash_map::Entry::Vacant(slot) = self.tags.entry(tag) else {
            return false;
        };
        slot.insert((until, elapsed + KEEP_TAG_FOR, group));
        *self.groups.entry(group).or_default() += 1;
        true
    }

    fn prune(&mut self, now: u32, elapsed: Instant) {
        self.next_prune = Some(elapsed + Duration::from_secs(1));
        // A client whose clock was wrong along with the server could have
        // used a tag in that window. After both expiries, returning the server
        // clock to that window can allow a replay of the forgotten tag.
        self.tags.retain(|_, (until, keep, group)| {
            if *until >= now || *keep > elapsed {
                return true;
            }
            let count = self.groups.get_mut(group).expect("live door tag group");
            *count -= 1;
            if *count == 0 {
                self.groups.remove(group);
            }
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SOURCE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
    use tokio::{io::AsyncWriteExt, net::TcpListener, time::sleep};

    #[tokio::test]
    async fn a_silent_public_source_gets_no_greeting() {
        use tokio::io::AsyncReadExt;
        let listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listen.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listen.accept().await.unwrap();
        let task = tokio::spawn(hello(
            server,
            crate::address::is_private("203.0.113.1".parse().unwrap(), false),
        ));
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).await.unwrap();
        assert!(task.await.unwrap().unwrap().is_none());
        assert!(reply.is_empty());
    }

    #[test]
    fn a_valid_door_token_counts_once() {
        let key = DoorKey::random();
        let label = door::new_token(&key).unwrap();
        let now = door::seconds().unwrap();
        let mut used = UsedDoors::default();
        assert!(!used.check(None, &key, now, SOURCE));
        assert!(used.check(Some(&label), &key, now, SOURCE));
        assert!(!used.check(Some(&label), &key, now, SOURCE));
        assert!(!used.check(Some(&label), &key, now + 2 * door::WINDOW + 1, SOURCE));
        assert!(!used.check(Some(&label), &key, now, SOURCE));
    }

    #[test]
    fn a_forward_jump_then_a_backward_correction_keeps_valid_door_tags() {
        let key = DoorKey::random();
        let seen = door::new_token(&key).unwrap();
        let fresh = door::new_token(&key).unwrap();
        let now = door::seconds().unwrap();
        let mut used = UsedDoors::default();
        assert!(used.check(Some(&seen), &key, now, SOURCE));
        assert!(!used.check(Some(&fresh), &key, now + 3 * door::WINDOW, SOURCE));
        assert!(used.check(Some(&fresh), &key, now, SOURCE));
        assert!(!used.check(Some(&seen), &key, now, SOURCE));
    }

    #[test]
    fn a_large_backward_correction_keeps_a_future_tag_until_time_returns_to_it() {
        let key = DoorKey::random();
        let seen = door::new_token(&key).unwrap();
        let fresh = door::new_token(&key).unwrap();
        let now = door::seconds().unwrap();
        let mut used = UsedDoors::default();
        assert!(used.check(Some(&seen), &key, now + door::WINDOW - 1, SOURCE));
        assert!(!used.check(Some(&seen), &key, now - 2 * door::WINDOW, SOURCE));
        assert!(used.check(Some(&fresh), &key, now - door::WINDOW + 1, SOURCE));
        assert!(!used.check(Some(&seen), &key, now, SOURCE));
    }

    #[tokio::test(start_paused = true)]
    async fn used_tags_expire_only_after_both_clocks_allow_it() {
        let key = DoorKey::random();
        let seen = door::new_token(&key).unwrap();
        let now = door::seconds().unwrap();
        let (_, until) = door::verify(&seen, &key, now).unwrap();
        let mut used = UsedDoors::default();
        assert!(used.check(Some(&seen), &key, now, SOURCE));
        used.prune(until + 1, Instant::now());
        assert_eq!(used.tags.len(), 1);
        tokio::time::advance(KEEP_TAG_FOR).await;
        used.prune(now, Instant::now());
        assert_eq!(used.tags.len(), 1);
        used.prune(until + 1, Instant::now());
        assert!(used.tags.is_empty());
        assert!(used.check(Some(&seen), &key, now, SOURCE));
    }

    #[tokio::test]
    async fn first_hello_can_arrive_after_a_retransmit_and_take_several_seconds() {
        let listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listen.local_addr().unwrap())
            .await
            .unwrap();
        let (server, _) = listen.accept().await.unwrap();
        let config = essorun_connection::tls::client_config(essorun_connection::tls::fingerprint(
            b"test key",
        ))
        .unwrap();
        let mut tls =
            rustls::ClientConnection::new(config, "relay.example".try_into().unwrap()).unwrap();
        let mut bytes = Vec::new();
        tls.write_tls(&mut bytes).unwrap();
        let send = async {
            sleep(Duration::from_millis(1250)).await;
            client.write_all(&bytes[..5]).await.unwrap();
            sleep(Duration::from_secs(2)).await;
            client.write_all(&bytes[5..]).await.unwrap();
        };
        let (result, ()) = tokio::join!(hello(server, true), send);
        assert!(
            result.unwrap().is_some(),
            "a delayed ClientHello must not get the old greeting"
        );
    }
}
