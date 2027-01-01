//! A private-network server for locked Essorun messages.

mod admin;
mod db;
mod limits;
mod locked;
mod peers;
mod service;
#[cfg(feature = "test-frames")]
#[doc(hidden)]
pub mod test_frames;

use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    net::{IpAddr, SocketAddr},
    os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use essorun_core::address::ServerAddress;
use nix::fcntl::{Flock, FlockArg};
use tokio::{
    net::{TcpListener, TcpSocket, UnixListener},
    task::{JoinError, JoinSet},
    time::{Instant, sleep_until},
};

use crate::{
    db::Db,
    service::{KEY_MISMATCH, Service},
};

pub struct Config {
    folder: PathBuf,
    listen: SocketAddr,
    loopback: bool,
    restore: bool,
}

impl Config {
    pub fn new(folder: &Path, listen: SocketAddr) -> Self {
        Self {
            folder: folder.into(),
            listen,
            loopback: false,
            restore: false,
        }
    }

    /// Keep a restored database closed from the first connection onward.
    pub fn restoring(mut self) -> Self {
        self.restore = true;
        self
    }

    /// Enables an ephemeral IPv4 loopback listener for tests in this process.
    #[doc(hidden)]
    pub fn for_tests(folder: &Path) -> Self {
        Self::for_tests_on(folder, SocketAddr::from(([127, 0, 0, 1], 0)))
    }

    /// Reuses a test listener's address after restarting the server.
    #[doc(hidden)]
    pub fn for_tests_on(folder: &Path, listen: SocketAddr) -> Self {
        Self {
            folder: folder.into(),
            listen,
            loopback: true,
            restore: false,
        }
    }
}

pub struct Server {
    listen: SocketAddr,
    tcp: Option<TcpListener>,
    waiting: Option<TcpSocket>,
    local: UnixListener,
    service: Shared,
    #[cfg(feature = "test-frames")]
    test_frames: Option<Arc<Path>>,
    _socket: SocketFile,
    _lock: Flock<File>,
}

type Shared = Arc<Mutex<Service>>;

impl Server {
    pub async fn bind(config: Config) -> io::Result<Self> {
        if !allowed(config.listen.ip(), config.loopback) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Listen on a private network address. Public, loopback and all-address listeners are refused.",
            ));
        }
        let socket = if config.listen.is_ipv4() {
            TcpSocket::new_v4()?
        } else {
            TcpSocket::new_v6()?
        };
        socket.set_reuseaddr(true)?;
        socket.bind(config.listen).map_err(|error| {
            io::Error::new(
                error.kind(),
                "Could not listen on the private network address.",
            )
        })?;
        let listen = socket.local_addr()?;
        let folder = config.folder;
        match DirBuilder::new().mode(0o700).create(&folder) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let data = fs::symlink_metadata(&folder)?;
        if !data.is_dir() || data.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "The server folder must be a private directory with mode 0700.",
            ));
        }
        let lock = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(folder.join("server.lock"))?;
        let lock = Flock::lock(lock, FlockArg::LockExclusiveNonblock)
            .map_err(|_| io::Error::other("The server folder is already in use."))?;
        let mut db = Db::open(&folder)?;
        if config.restore {
            db.close_for_restore()
                .map_err(|problem| io::Error::other(problem.text()))?;
        }
        let identity = db.load_identity()?;
        // A bound socket reserves the port for local recovery. It accepts no
        // connection until a current identity has been committed.
        let (tcp, waiting) = if identity.is_some() {
            (Some(socket.listen(1024)?), None)
        } else {
            (None, Some(socket))
        };
        let mut service = Service::load(db)?;
        service.use_identity(identity);
        let service = Arc::new(Mutex::new(service));
        let path = folder.join("server.sock");
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if !metadata.file_type().is_socket() {
                return Err(io::Error::other(
                    "The server socket path is already in use.",
                ));
            }
            fs::remove_file(&path)?;
        }
        let local = UnixListener::bind(&path)?;
        let socket = SocketFile(path);
        fs::set_permissions(&socket.0, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            listen,
            tcp,
            waiting,
            local,
            service,
            #[cfg(feature = "test-frames")]
            test_frames: config.loopback.then(|| Arc::from(folder.as_path())),
            _socket: socket,
            _lock: lock,
        })
    }

    pub fn socket_address(&self) -> io::Result<SocketAddr> {
        Ok(self.listen)
    }

    pub fn address(&self) -> io::Result<ServerAddress> {
        self.service
            .lock()
            .map_err(|_| stopped())?
            .address(self.listen.into())
            .ok_or_else(|| io::Error::other(KEY_MISMATCH.trim_end()))
    }

    pub async fn run(mut self) -> io::Result<()> {
        let listen = self.socket_address()?;
        if self.tcp.is_some() {
            log(format_args!("Server listening."));
        } else {
            log(format_args!("{}", KEY_MISMATCH.trim_end()));
        }
        let mut identities = self
            .service
            .lock()
            .map_err(|_| stopped())?
            .identity_updates();
        let mut tcp = JoinSet::new();
        let mut local = JoinSet::new();
        let mut next_tcp = Instant::now();
        let mut next_local = next_tcp;
        let mut clean_up = next_tcp;
        loop {
            tokio::select! {
                result = identities.changed(), if self.waiting.is_some() => {
                    result.map_err(io::Error::other)?;
                    self.tcp = Some(self.waiting.take().unwrap().listen(1024)?);
                    log(format_args!("Server listening."));
                }
                Some(result) = tcp.join_next(), if !tcp.is_empty() => worker_result(result)?,
                Some(result) = local.join_next(), if !local.is_empty() => worker_result(result)?,
                _ = sleep_until(clean_up) => {
                    let result = self.service.lock().map_err(|_| stopped())?.maintain();
                    let pause = match result {
                        Ok(true) => limits::CLEANUP_PAUSE,
                        Ok(false) | Err(essorun_connection::Problem::DiskFull) => limits::CLEANUP_RETRY,
                        Err(problem) => {
                            log(format_args!("Could not clean up deleted copies. {}", problem.text()));
                            limits::CLEANUP_RETRY
                        }
                    };
                    clean_up = Instant::now() + pause;
                }
                accepted = async { sleep_until(next_tcp).await; self.tcp.as_ref().unwrap().accept().await },
                    if self.tcp.is_some() && remote_room(&tcp) => {
                    let (stream, address) = match accepted {
                        Ok(connection) => connection,
                        Err(error) => {
                            log(format_args!("TCP accept failed. {error}. Retrying."));
                            next_tcp = Instant::now() + limits::ACCEPT_PAUSE;
                            continue;
                        }
                    };
                    let service = self.service.clone();
                    let hello = {
                        let mut service = service.lock().map_err(|_| stopped())?;
                        service.identity().and_then(|identity| {
                            service.begin_hello(address.ip()).map(|place| (place, identity))
                        })
                    };
                    if let Some((hello, identity)) = hello {
                        let place = peers::HelloPlace::new(service, hello);
                        tcp.spawn(peers::serve(
                            stream, address, place, allowed(address.ip(), listen.ip().is_loopback()), identity.tls.clone(), identity.public_key.clone(),
                            #[cfg(feature = "test-frames")]
                            self.test_frames.clone(),
                        ));
                    }
                }
                accepted = async { sleep_until(next_local).await; self.local.accept().await } => {
                    match accepted {
                        Ok((stream, _)) if local.len() < limits::ADMIN_CONNECTIONS => {
                            local.spawn(admin::serve(self.service.clone(), stream, listen));
                        }
                        Ok(_) => {}
                        Err(error) => {
                            log(format_args!("Local accept failed. {error}. Retrying."));
                            next_local = Instant::now() + limits::ACCEPT_PAUSE;
                        }
                    }
                }
            }
        }
    }
}

fn remote_room<T: 'static>(tasks: &JoinSet<T>) -> bool {
    tasks.len() < limits::REMOTE_CONNECTIONS
}

pub(crate) fn log(message: std::fmt::Arguments<'_>) {
    let _ = writeln!(io::stderr(), "{message}");
}

fn stopped() -> io::Error {
    io::Error::other("A server worker failed. Restart to load the committed database.")
}

fn worker_result(result: Result<(), JoinError>) -> io::Result<()> {
    // A panic may poison the live state after a commit. Stop all workers and
    // use SQLite recovery on restart rather than continuing with that state.
    if result.is_err_and(|error| error.is_panic()) {
        Err(stopped())
    } else {
        Ok(())
    }
}

struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn allowed(ip: IpAddr, loopback: bool) -> bool {
    if loopback && ip.is_loopback() {
        return true;
    }
    match ip {
        IpAddr::V4(ip) => {
            ip.is_private() || {
                let [first, second, ..] = ip.octets();
                first == 100 && (64..128).contains(&second)
            }
        }
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

#[cfg(test)]
mod tests;
