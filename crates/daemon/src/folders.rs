//! Where everything is on this machine, and who may open it.

use std::{
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use essorun_core::id::Id;

/// The longest name that a socket may have, on every system.
const LONGEST_SOCKET: usize = 103;

/// How long to wait for the lock of a daemon that is just ending.
const LOCK_PATIENCE: Duration = Duration::from_secs(1);

/// Why the daemon does not start. The texts are for the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("there is no home folder, so Essorun does not know where to keep its files")]
    NoHome,
    #[error("the folder of Essorun must be a full path without special signs: {}", .0.display())]
    BadName(PathBuf),
    #[error("the path of the folder is too long: {}", .0.display())]
    TooLong(PathBuf),
    #[error("{} could not be made or opened: {reason}", path.display())]
    Io {
        path: PathBuf,
        reason: std::io::Error,
    },
    #[error("{} is not a folder", .0.display())]
    NotAFolder(PathBuf),
    #[error("{} belongs to somebody else", .0.display())]
    SomebodyElse(PathBuf),
    #[error("other people can open this folder. Close it with: chmod 700 \"{}\"", .0.display())]
    Open(PathBuf),
    #[error("Essorun is already running on this machine")]
    AlreadyRunning,
}

#[derive(Debug, Clone)]
pub struct Folders {
    base: PathBuf,
    /// Where Essorun is when nobody names another folder.
    usual: Option<PathBuf>,
}

impl Folders {
    /// `ESSORUN_FOLDER`, or the usual place of this system. The command-line
    /// tool looks in the same place.
    pub fn find() -> Result<Self, Error> {
        let home = std::env::home_dir().filter(|home| home.is_absolute());
        let usual = home.map(|home| {
            home.join(if cfg!(target_os = "macos") {
                "Library/Application Support/Essorun"
            } else {
                ".local/share/essorun"
            })
        });
        let Some(folder) = std::env::var_os("ESSORUN_FOLDER") else {
            let base = usual.clone().ok_or(Error::NoHome)?;
            return Ok(Self { base, usual });
        };
        // A test looks only at its own folder.
        #[cfg(debug_assertions)]
        let usual = usual.filter(|_| crate::testing::settings().is_none());
        Ok(Self {
            base: folder.into(),
            usual,
        })
    }

    /// Makes the folders that are missing, and refuses folders that somebody
    /// else could read or change.
    pub fn prepare(mut self) -> Result<Self, Error> {
        make(&self.base)?;
        let real = self.base.canonicalize();
        self.base = real.map_err(|reason| io(&self.base, reason))?;
        // The agents read some signs as a pattern, so they are refused there too.
        let special = ['*', '?', '[', ']', '{', '}', '\\', '"', '\n', '\r'];
        let name = self.base.to_str();
        if name.is_none_or(|name| name.contains(special)) {
            return Err(Error::BadName(self.base));
        }
        if self.socket().as_os_str().len() > LONGEST_SOCKET {
            return Err(Error::TooLong(self.base));
        }
        for name in [
            "private",
            "private/agents",
            "workspaces",
            "temp",
            "cache",
            "attachments",
            "set-aside",
        ] {
            make(&self.base.join(name))?;
        }
        Ok(self)
    }

    /// Hidden from agents: the database (including the keys) and the socket.
    pub fn private(&self) -> PathBuf {
        self.base.join("private")
    }

    /// Also the private folder in the usual place, where the command-line tool
    /// keeps its keys when this daemon uses another folder.
    pub fn all_private(&self) -> Vec<PathBuf> {
        let usual = self.usual.iter().map(|base| base.join("private"));
        std::iter::once(self.private()).chain(usual).collect()
    }

    pub fn database(&self) -> PathBuf {
        self.private().join("daemon.db")
    }

    pub fn socket(&self) -> PathBuf {
        self.private().join("daemon.sock")
    }

    /// Where the agents keep what they need for all sessions. It must stay the
    /// same, or no conversation can be continued.
    pub fn agents(&self) -> PathBuf {
        self.private().join("agents")
    }

    /// The ready-made programs that translate between Essorun and an agent.
    pub fn connectors(&self) -> PathBuf {
        self.base.join("connectors")
    }

    pub fn workspaces(&self) -> PathBuf {
        self.base.join("workspaces")
    }

    pub fn workspace(&self, session: &Id) -> PathBuf {
        self.workspaces().join(session.as_str())
    }

    /// What an interrupted check left in the workspace of a session, and what the user
    /// changed there since then. It is removed together with the session.
    pub fn set_aside(&self, session: &Id) -> PathBuf {
        self.base.join("set-aside").join(session.as_str())
    }

    pub fn attachments(&self) -> PathBuf {
        self.base.join("attachments")
    }

    pub fn all_temp(&self) -> PathBuf {
        self.base.join("temp")
    }

    /// For temporary files of one session.
    pub fn temp(&self, session: &Id) -> PathBuf {
        self.all_temp().join(session.as_str())
    }

    /// Packages that a setup command downloaded. Each project has its own, so
    /// that a bad package cannot reach another project. The name of a project
    /// is checked before it gets here.
    pub fn cache(&self, project: &str) -> PathBuf {
        self.base.join("cache").join(project)
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Only one daemon may run. The system opens the lock again when our
    /// program ends, also after `kill -9`.
    pub fn lock(&self) -> Result<File, Error> {
        let path = self.private().join("daemon.lock");
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .map_err(|reason| io(&path, reason))?;
        let end = Instant::now() + LOCK_PATIENCE;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                // A daemon that was just killed can hold it for a moment longer.
                Err(TryLockError::WouldBlock) if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => return Err(Error::AlreadyRunning),
                Err(TryLockError::Error(reason)) => return Err(io(&path, reason)),
            }
        }
    }
}

fn io(path: &Path, reason: std::io::Error) -> Error {
    Error::Io {
        path: path.into(),
        reason,
    }
}

/// Makes a folder that only the user can open. An existing one must be like that.
pub fn make(folder: &Path) -> Result<(), Error> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
        .or_else(|error| match error.kind() {
            // `check` says what is wrong with it.
            std::io::ErrorKind::AlreadyExists => Ok(()),
            _ => Err(io(folder, error)),
        })?;
    check(folder)
}

fn check(folder: &Path) -> Result<(), Error> {
    let data = fs::symlink_metadata(folder).map_err(|reason| io(folder, reason))?;
    if !data.is_dir() {
        return Err(Error::NotAFolder(folder.into()));
    }
    if data.uid() != nix::unistd::getuid().as_raw() {
        return Err(Error::SomebodyElse(folder.into()));
    }
    if data.mode() & 0o077 != 0 {
        return Err(Error::Open(folder.into()));
    }
    Ok(())
}

/// Says when the disk is almost full: when fewer bytes are free than `least`, or
/// a smaller part of it than `percent`.
// The Mac counts with smaller numbers, so they are converted.
#[allow(clippy::useless_conversion)]
pub fn disk_warning(folder: &Path, least: u64, percent: u64) -> Option<String> {
    let disk = nix::sys::statvfs::statvfs(folder).ok()?;
    let block = u64::from(disk.fragment_size());
    let (free, all) = (
        block.saturating_mul(u64::from(disk.blocks_available())),
        block.saturating_mul(u64::from(disk.blocks())),
    );
    let megabytes = free / (1024 * 1024);
    let is_little = free < least || free < all / 100 * percent;
    is_little.then(|| format!("The disk is almost full: {megabytes} MB are free."))
}
