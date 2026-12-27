//! A private-network server for locked Essorun messages.

mod admin;
mod db;
mod limits;
mod peers;
mod service;

use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io,
    net::{IpAddr, SocketAddr},
    os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use nix::fcntl::{Flock, FlockArg};
use tokio::{
    net::{TcpListener, UnixListener},
    task::JoinSet,
};

use crate::{db::Db, service::Service};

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
        Self {
            folder: folder.into(),
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            loopback: true,
            restore: false,
        }
    }
}

pub struct Server {
    tcp: TcpListener,
    local: UnixListener,
    service: Shared,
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
        let tcp = TcpListener::bind(config.listen).await.map_err(|error| {
            io::Error::new(
                error.kind(),
                "Could not listen on the private network address.",
            )
        })?;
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
        let service = Arc::new(Mutex::new(Service::load(db)?));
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
            tcp,
            local,
            service,
            _socket: socket,
            _lock: lock,
        })
    }

    pub fn address(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }

    pub async fn run(self) -> io::Result<()> {
        eprintln!("Server listening.");
        let mut tcp = JoinSet::new();
        let mut local = JoinSet::new();
        loop {
            tokio::select! {
                Some(_) = tcp.join_next(), if !tcp.is_empty() => {}
                Some(_) = local.join_next(), if !local.is_empty() => {}
                accepted = self.tcp.accept() => {
                    let (stream, address) = accepted?;
                    let service = self.service.clone();
                    let permit = service.lock().unwrap().accept(address.ip());
                    if let Some(permit) = permit {
                        tcp.spawn(peers::serve(service, stream, address.ip(), permit));
                    }
                }
                accepted = self.local.accept() => {
                    let (stream, _) = accepted?;
                    if local.len() < limits::ADMIN_CONNECTIONS {
                        local.spawn(admin::serve(self.service.clone(), stream));
                    }
                }
            }
        }
    }
}

struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn allowed(ip: IpAddr, loopback: bool) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            ip.is_private()
                || {
                    let [first, second, ..] = ip.octets();
                    first == 100 && (64..128).contains(&second)
                }
                || (loopback && ip.octets() == [127, 0, 0, 1])
        }
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

#[cfg(test)]
mod tests;
