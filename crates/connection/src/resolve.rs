use std::{
    collections::HashMap,
    io,
    net::{SocketAddr, ToSocketAddrs},
    sync::{Arc, LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};

use tokio::sync::watch;

const MAX_RUNNING: usize = 2;
const KEEP_FOR: Duration = Duration::from_secs(30);
const MAX_KEPT: usize = 32;

type Name = (String, u16);
type Answer = Arc<io::Result<Vec<SocketAddr>>>;
type Waiter = watch::Receiver<Option<Answer>>;

struct Lookup {
    answer: Waiter,
    expires: Option<Instant>,
}

#[derive(Clone, Default)]
pub(super) struct Resolver(Arc<Mutex<HashMap<Name, Lookup>>>);

static SYSTEM: LazyLock<Resolver> = LazyLock::new(Resolver::default);

pub(super) async fn resolve(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    SYSTEM
        .lookup(host, port, |host, port| {
            Ok((host, port).to_socket_addrs()?.collect())
        })
        .await
}

impl Resolver {
    pub(super) async fn lookup(
        &self,
        host: &str,
        port: u16,
        resolve: impl FnOnce(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + 'static,
    ) -> io::Result<Vec<SocketAddr>> {
        let name = (host.to_owned(), port);
        let mut waiter = self.start_or_join(&name, resolve)?;
        let answer = waiter
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|answer| answer.clone());
        let mut lookups = self.0.lock().unwrap();
        if lookups
            .get(&name)
            .is_some_and(|one| one.answer.same_channel(&waiter))
        {
            lookups.remove(&name);
        }
        drop(lookups);
        match answer.as_deref() {
            Some(Ok(addresses)) => Ok(addresses.clone()),
            Some(Err(error)) => Err(error.raw_os_error().map_or_else(
                || io::Error::new(error.kind(), error.to_string()),
                io::Error::from_raw_os_error,
            )),
            None => Err(io::Error::other("server name lookup ended")),
        }
    }

    fn start_or_join(
        &self,
        name: &Name,
        resolve: impl FnOnce(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + 'static,
    ) -> io::Result<Waiter> {
        let mut lookups = self.0.lock().unwrap();
        let now = Instant::now();
        lookups.retain(|_, one| {
            one.expires
                .map_or_else(|| one.answer.has_changed().is_ok(), |expires| expires > now)
        });
        if let Some(one) = lookups.get(name) {
            return Ok(if one.expires.is_none() {
                one.answer.clone()
            } else {
                lookups.remove(name).unwrap().answer
            });
        }
        if lookups.values().filter(|one| one.expires.is_none()).count() >= MAX_RUNNING {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }

        let (send, answer) = watch::channel(None);
        let state = self.clone();
        let host = name.clone();
        // The system resolver is blocking and cannot be cancelled. Dropping the
        // waiter leaves the thread detached, without taking a Tokio worker.
        thread::Builder::new()
            .name("essorun-dns".into())
            .spawn(move || {
                let result = resolve(&host.0, host.1);
                let mut lookups = state.0.lock().unwrap();
                if matches!(&result, Ok(addresses) if !addresses.is_empty()) {
                    if lookups.len() >= MAX_KEPT + MAX_RUNNING
                        && let Some(oldest) = lookups
                            .iter()
                            .filter_map(|(name, one)| one.expires.map(|expires| (expires, name)))
                            .min()
                            .map(|(_, name)| name.clone())
                    {
                        lookups.remove(&oldest);
                    }
                    // A caller which reads this answer removes it. A caller which
                    // times out leaves it for the next connection to take once.
                    lookups.get_mut(&host).unwrap().expires = Some(Instant::now() + KEEP_FOR);
                } else {
                    lookups.remove(&host);
                }
                let _ = send.send_replace(Some(Arc::new(result)));
            })?;
        lookups.insert(
            name.clone(),
            Lookup {
                answer: answer.clone(),
                expires: None,
            },
        );
        Ok(answer)
    }
}
