use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use essorun_core::{
    address::ServerAddress,
    devices::{COMPUTER_KEYS, DeviceList},
    id::Id,
    keys::DeviceKeys,
    members::Change,
};
use nix::{
    fcntl::{Flock, FlockArg, OFlag},
    unistd::{fsync, geteuid},
};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use super::Error;

const HEADER: &[u8] = b"essorun/computer/1\0";
const MAX_FILE: u64 = 128 * 1024 * 1024;
const TEMP_PREFIX: &str = ".tmp-essorun-";

#[cfg(any(test, target_os = "macos"))]
pub(super) mod security;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct State {
    pub active: Option<Profile>,
    pub pending: Option<Pending>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Profile {
    pub address: ServerAddress,
    #[serde(default)]
    pub door_revision: u64,
    #[serde(default)]
    pub address_generation: u64,
    pub id: Id,
    pub keys: Vec<u8>,
    pub list: Vec<u8>,
    pub shown: [u64; 2],
    pub blocked: bool,
    #[serde(default)]
    pub confirming_join: bool,
    #[serde(default)]
    pub recovery_notices: Vec<(Id, [u8; 32], u64)>,
}

impl Profile {
    pub fn new(address: ServerAddress, id: Id, keys: &DeviceKeys, list: &DeviceList) -> Self {
        Self {
            address,
            door_revision: 0,
            address_generation: 0,
            id,
            keys: keys.to_secret_bytes().to_vec(),
            list: list.to_secret_bytes().to_vec(),
            shown: [0; 2],
            blocked: false,
            confirming_join: false,
            recovery_notices: Vec::new(),
        }
    }

    pub fn keys(&self) -> Result<DeviceKeys, Error> {
        Ok(DeviceKeys::from_secret_bytes(&self.keys)?)
    }

    pub fn list(&self) -> Result<DeviceList, Error> {
        Ok(DeviceList::from_own_database(&self.list)?)
    }

    pub(super) fn take_login_door(
        &mut self,
        peer: &essorun_connection::Client,
    ) -> Result<(), Error> {
        if let Some(door) = peer.door_update() {
            self.address = door.apply(&self.address)?;
            self.door_revision = door.revision;
        }
        Ok(())
    }

    pub fn set_list(&mut self, list: &DeviceList) {
        self.list.zeroize();
        self.list = list.to_secret_bytes().to_vec();
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        self.keys.zeroize();
        self.list.zeroize();
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Pending {
    Start {
        candidate: Profile,
        change: Vec<u8>,
        first: bool,
    },
    Edit {
        change: Vec<u8>,
        purpose: Purpose,
    },
    Join(Join),
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Join {
    pub candidate: Profile,
    pub name: essorun_core::name::Name,
    pub code: String,
    pub offer: Vec<u8>,
    // Old pending offers without this field could already have been written.
    #[serde(default = "possibly_sent")]
    pub attempted: bool,
    pub made: i64,
    pub welcome: Option<Vec<u8>>,
}

fn possibly_sent() -> bool {
    true
}

impl Drop for Join {
    fn drop(&mut self) {
        self.code.zeroize();
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) enum Purpose {
    Add {
        name: essorun_core::name::Name,
        slot: Id,
        welcome: Vec<u8>,
        words: String,
        #[serde(default)]
        member: Option<Id>,
        #[serde(default)]
        delivered: bool,
    },
    Remove {
        name: essorun_core::name::Name,
        new_words: bool,
    },
    Words,
}

pub(super) fn decode_change(bytes: &[u8]) -> Result<Change, Error> {
    Ok(Change::from_bytes(bytes)?)
}

pub(super) struct Vault {
    pub(super) folder: PathBuf,
    key: Option<Zeroizing<[u8; 32]>>,
    pub revision: Option<[u8; 24]>,
    pub state: State,
}

#[derive(PartialEq, Eq)]
struct Operation {
    active: Option<(ServerAddress, Id, bool)>,
    pending: Option<Zeroizing<Vec<u8>>>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Review {
    operation: Operation,
    list: Option<essorun_core::members::MembersName>,
}

fn private(metadata: &fs::Metadata) -> bool {
    metadata.uid() == geteuid().as_raw() && metadata.mode() & 0o077 == 0
}

fn private_file(path: &Path, create: bool) -> Result<File, Error> {
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)?;
    let data = file.metadata()?;
    if !data.is_file() || !private(&data) || data.nlink() != 1 {
        return Err(Error::PrivateFolder);
    }
    Ok(file)
}

impl Vault {
    pub(super) fn base(&self) -> Result<&Path, Error> {
        self.folder.parent().ok_or(Error::PrivateFolder)
    }

    pub fn open(base: &Path) -> Result<Self, Error> {
        DirBuilder::new().recursive(true).mode(0o700).create(base)?;
        let base_meta = fs::symlink_metadata(base)?;
        if !base_meta.is_dir() || !private(&base_meta) {
            return Err(Error::PrivateFolder);
        }
        let folder = base.canonicalize()?.join("private");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)?;
        let metadata = fs::symlink_metadata(&folder)?;
        if !metadata.is_dir() || !private(&metadata) {
            return Err(Error::PrivateFolder);
        }
        let mut vault = Self {
            folder,
            key: None,
            revision: None,
            state: State::default(),
        };
        {
            let _lock = vault.lock("computer.lock")?;
            vault.clean_temporary_files()?;
        }
        vault.reload()?;
        Ok(vault)
    }

    fn clean_temporary_files(&self) -> Result<(), Error> {
        for entry in fs::read_dir(&self.folder)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let fresh_format = name.strip_prefix(TEMP_PREFIX);
            let Some(suffix) = fresh_format.or_else(|| name.strip_prefix(".tmp")) else {
                continue;
            };
            if suffix.len() != 6 || !suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
                continue;
            }
            let metadata = match fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if !metadata.is_file() || !private(&metadata) || metadata.nlink() != 1 {
                continue;
            }
            // Older tools could write a record without the common lock.
            if fresh_format.is_none()
                && !metadata
                    .modified()
                    .ok()
                    .and_then(|at| at.elapsed().ok())
                    .is_some_and(|age| age >= Duration::from_secs(3600))
            {
                continue;
            }
            match fs::remove_file(entry.path()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub(super) fn lock(&self, file: &str) -> Result<Flock<File>, Error> {
        let mut file = private_file(&self.folder.join(file), true)?;
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
                Ok(locked) => return Ok(locked),
                Err((pending, nix::errno::Errno::EWOULDBLOCK)) => {
                    if Instant::now() >= until {
                        return Err(Error::InUse);
                    }
                    file = pending;
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err((_, error)) => return Err(Error::Storage(error.into())),
            }
        }
    }

    // Only writers of server mutations take this lock. The vault stays readable
    // while a server mutation is in flight, including while approval is pending.
    pub fn mutation(&mut self) -> Result<Flock<File>, Error> {
        let guard = self.lock("computer.mutation")?;
        let before = self.operation();
        self.reload()?;
        if self.operation() != before {
            return Err(Error::StaleReview);
        }
        Ok(guard)
    }

    fn operation(&self) -> Operation {
        let active = self
            .state
            .active
            .as_ref()
            .map(|one| (one.address.clone(), one.id.clone(), one.blocked));
        let pending = self.state.pending.as_ref().map(|one| {
            Zeroizing::new(serde_json::to_vec(one).expect("a saved operation serializes"))
        });
        Operation { active, pending }
    }

    pub fn review(&self) -> Result<Review, Error> {
        let list = self
            .state
            .active
            .as_ref()
            .map(|profile| profile.list().map(|list| list.members().name()))
            .transpose()?;
        Ok(Review {
            operation: self.operation(),
            list,
        })
    }

    pub fn observe(&mut self, next: State) -> Result<(), Error> {
        let file = private_file(&self.folder.join("computer.mutation"), true)?;
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(_guard) => match self.save(next) {
                Err(Error::StaleReview) => Ok(()),
                result => result,
            },
            Err((_, nix::errno::Errno::EWOULDBLOCK)) => Ok(()),
            Err((_, error)) => Err(Error::Storage(error.into())),
        }
    }

    pub(super) fn read_record<T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
        max: u64,
    ) -> Result<Option<T>, Error> {
        let file = match private_file(&self.folder.join(name), false) {
            Ok(file) => file,
            Err(Error::Storage(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let key = self.key.as_ref().ok_or(Error::LockedFile)?;
        let mut bytes = Vec::new();
        file.take(max + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > max {
            return Err(Error::LockedFile);
        }
        let (nonce, text) = bytes.split_at_checked(24).ok_or(Error::LockedFile)?;
        let nonce: [u8; 24] = nonce.try_into().map_err(|_| Error::LockedFile)?;
        let plain = XChaCha20Poly1305::new((&**key).into())
            .decrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: text,
                    aad: name.as_bytes(),
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| Error::LockedFile)?;
        serde_json::from_slice(&plain)
            .map(Some)
            .map_err(|_| Error::LockedFile)
    }

    pub(super) fn write_record(
        &self,
        name: &str,
        value: &impl Serialize,
        max: u64,
    ) -> Result<(), Error> {
        let key = self.key.as_ref().ok_or(Error::LockedFile)?;
        let plain = Zeroizing::new(serde_json::to_vec(value).map_err(|_| Error::LockedFile)?);
        if plain.len() as u64 > max.saturating_sub(40) {
            return Err(Error::LockedFile);
        }
        let mut nonce = [0; 24];
        random(&mut nonce)?;
        let text = XChaCha20Poly1305::new((&**key).into())
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &plain,
                    aad: name.as_bytes(),
                },
            )
            .map_err(|_| Error::LockedFile)?;
        let _lock = self.lock("computer.lock")?;
        let mut file = temporary_file(&self.folder)?;
        file.write_all(&nonce)?;
        file.write_all(&text)?;
        file.as_file().sync_all()?;
        file.persist(self.folder.join(name))
            .map_err(|error| error.error)?;
        fsync(File::open(&self.folder)?).map_err(io::Error::from)?;
        Ok(())
    }

    fn check_revision(&self) -> Result<(), Error> {
        let actual = match private_file(&self.folder.join(COMPUTER_KEYS), false) {
            Ok(mut file) => {
                let mut header = [0; HEADER.len() + 24];
                file.read_exact(&mut header)?;
                let nonce = header.strip_prefix(HEADER).ok_or(Error::LockedFile)?;
                Some(nonce.try_into().map_err(|_| Error::LockedFile)?)
            }
            Err(Error::Storage(error)) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if actual != self.revision {
            return Err(Error::StaleReview);
        }
        Ok(())
    }

    pub fn reload(&mut self) -> Result<(), Error> {
        let _read = self.lock("computer.lock")?;
        if self.check_revision().is_ok() {
            return Ok(());
        }
        match private_file(&self.folder.join(COMPUTER_KEYS), false) {
            Ok(file) => {
                let key = match &self.key {
                    Some(key) => key.clone(),
                    None => platform::key(&self.folder, false)?,
                };
                let mut bytes = Vec::new();
                file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 > MAX_FILE {
                    return Err(Error::LockedFile);
                }
                let data = bytes.strip_prefix(HEADER).ok_or(Error::LockedFile)?;
                let (nonce, text) = data.split_at_checked(24).ok_or(Error::LockedFile)?;
                let nonce: [u8; 24] = nonce.try_into().map_err(|_| Error::LockedFile)?;
                let plain = XChaCha20Poly1305::new((&*key).into())
                    .decrypt(
                        &XNonce::from(nonce),
                        Payload {
                            msg: text,
                            aad: HEADER,
                        },
                    )
                    .map(Zeroizing::new)
                    .map_err(|_| Error::LockedFile)?;
                self.state = serde_json::from_slice(&plain).map_err(|_| Error::LockedFile)?;
                self.key = Some(key);
                self.revision = Some(nonce);
            }
            Err(Error::Storage(error)) if error.kind() == io::ErrorKind::NotFound => {
                self.state = State::default();
                self.revision = None;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub fn save(&mut self, next: State) -> Result<(), Error> {
        let _write = self.lock("computer.lock")?;
        self.check_revision()?;
        let key = match &self.key {
            Some(key) => key,
            None => self.key.insert(platform::key(&self.folder, true)?),
        };
        let plain = Zeroizing::new(serde_json::to_vec(&next).map_err(|_| Error::LockedFile)?);
        if plain.len() as u64 > MAX_FILE - 128 {
            return Err(Error::LockedFile);
        }
        let mut nonce = [0; 24];
        random(&mut nonce)?;
        let text = XChaCha20Poly1305::new((&**key).into())
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &plain,
                    aad: HEADER,
                },
            )
            .map_err(|_| Error::LockedFile)?;
        let mut file = temporary_file(&self.folder)?;
        file.write_all(HEADER)?;
        file.write_all(&nonce)?;
        file.write_all(&text)?;
        file.as_file().sync_all()?;
        file.persist(self.folder.join(COMPUTER_KEYS))
            .map_err(|error| error.error)?;
        self.state = next;
        self.revision = Some(nonce);
        fsync(File::open(&self.folder)?).map_err(io::Error::from)?;
        Ok(())
    }
}

fn random(bytes: &mut [u8]) -> io::Result<()> {
    getrandom::fill(bytes).map_err(io::Error::other)
}

fn temporary_file(folder: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile_in(folder)
}

#[test]
fn saved_profiles_and_pending_starts_keep_server_addresses() {
    use std::os::unix::fs::PermissionsExt;

    use essorun_core::address::{DoorKey, ServerAddress, ServerKey};

    let legacy = serde_json::json!({
        "address": "[fd00::1%5]:7443",
        "id": Id::random(),
        "keys": [], "list": [], "shown": [0, 0], "blocked": false,
    });
    let mut profile: Profile = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(
        profile.address,
        ServerAddress::from("[fd00::1%5]:7443".parse::<std::net::SocketAddr>().unwrap())
    );
    assert_eq!(
        serde_json::to_value(&profile).unwrap()["address"],
        legacy["address"]
    );
    let old_address = profile.address.clone();
    let active = profile.clone();
    profile.address = old_address
        .clone()
        .with_keys(ServerKey::from_bytes([7; 16]), DoorKey::from_bytes([8; 16]));
    let address = profile.address.clone();
    let state = State {
        active: Some(active),
        pending: Some(Pending::Start {
            candidate: profile,
            change: vec![],
            first: true,
        }),
    };
    let folder = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    #[cfg(target_os = "macos")]
    let keychain = super::TestKeychain::new(folder.path()).unwrap();
    #[cfg(target_os = "macos")]
    let _scope = super::use_test_keychain(keychain.path());
    let mut vault = Vault::open(folder.path()).unwrap();
    vault.save(state).unwrap();
    drop(vault);
    let loaded = Vault::open(folder.path()).unwrap().state;
    assert_eq!(loaded.active.unwrap().address, old_address);
    let Some(Pending::Start { candidate, .. }) = loaded.pending else {
        panic!("lost pending start")
    };
    assert_eq!(candidate.address, address);
}

#[test]
fn a_waiting_security_process_is_killed_and_reaped() {
    use std::{os::unix::process::ExitStatusExt, process::Command};

    let folder = tempfile::tempdir().unwrap();
    let pid_file = folder.path().join("pid");
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            "echo $$ > \"$1\"; echo waiting >&2; exec sleep 120",
            "fixture",
        ])
        .arg(&pid_file);
    let started = Instant::now();
    let result = security::run(command, None, Duration::from_secs(1));
    assert!(
        matches!(result, Err(Error::KeychainTimeout { status, stderr })
        if status.signal() == Some(nix::libc::SIGKILL) && stderr == "waiting")
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid = fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pid = nix::unistd::Pid::from_raw(pid);
    assert_eq!(
        nix::sys::wait::waitpid(pid, None),
        Err(nix::errno::Errno::ECHILD)
    );
    assert_eq!(
        nix::sys::signal::kill(pid, None),
        Err(nix::errno::Errno::ESRCH)
    );
}

#[test]
fn security_pipes_keep_the_answer_separate_from_diagnostics() {
    let mut command = std::process::Command::new("/bin/sh");
    command.args([
        "-c",
        "read line; printf '%s' \"$line\"; printf 'error %064d\n' 0 >&2; exit 9",
    ]);
    let output = security::run(command, Some(b"answer\n"), Duration::from_secs(5)).unwrap();
    assert_eq!(output.status.code(), Some(9));
    assert_eq!(&*output.stdout, b"answer");
    assert!(matches!(output.failure("read the key"),
        Error::KeychainCommand { stderr, .. } if stderr == "error [hidden]"));
}

#[test]
fn opening_cleans_abandoned_owned_temporary_files_only() {
    use std::{
        fs::FileTimes,
        os::unix::fs::{PermissionsExt, symlink},
        time::SystemTime,
    };

    let base = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let vault = Vault::open(base.path()).unwrap();
    let abandoned = temporary_file(&vault.folder).unwrap().keep().unwrap().1;
    let (old_file, old_path) = tempfile::NamedTempFile::new_in(&vault.folder)
        .unwrap()
        .keep()
        .unwrap();
    old_file
        .set_times(FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(7200)))
        .unwrap();
    let active_legacy = tempfile::NamedTempFile::new_in(&vault.folder).unwrap();
    let other = vault.folder.join(".tmp-unrelated");
    File::create(&other).unwrap();
    let alias = vault.folder.join(".tmp-essorun-123xyz");
    symlink(&other, &alias).unwrap();
    Vault::open(base.path()).unwrap();
    assert!(!abandoned.exists());
    assert!(!old_path.exists());
    assert!(active_legacy.path().is_file());
    assert!(other.is_file());
    assert!(alias.is_symlink());
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::*;

    pub(super) fn key(folder: &Path, create: bool) -> Result<Zeroizing<[u8; 32]>, Error> {
        let path = folder.join("computer.key");
        match private_file(&path, false) {
            Ok(mut file) => {
                let mut key = Zeroizing::new([0; 32]);
                file.read_exact(&mut *key)?;
                if file.read(&mut [0])? != 0 {
                    return Err(Error::LockedFile);
                }
                Ok(key)
            }
            Err(Error::Storage(error)) if create && error.kind() == io::ErrorKind::NotFound => {
                let mut key = Zeroizing::new([0; 32]);
                random(&mut *key)?;
                let mut file = temporary_file(folder)?;
                file.write_all(&*key)?;
                file.as_file().sync_all()?;
                file.persist_noclobber(path).map_err(|error| error.error)?;
                fsync(File::open(folder)?).map_err(io::Error::from)?;
                Ok(key)
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::{fmt::Write as _, os::unix::ffi::OsStrExt, process::Command};

    const SERVICE: &str = "Essorun computer state";
    const TOOL: &str = "/usr/bin/security";

    pub(super) fn key(folder: &Path, create: bool) -> Result<Zeroizing<[u8; 32]>, Error> {
        // Keep the service and account unchanged so existing items can be read.
        let mut account = String::new();
        for byte in folder.as_os_str().as_bytes() {
            write!(account, "{byte:02x}").expect("writing to a string");
        }
        #[cfg(any(test, feature = "test-keychain"))]
        let keychain = Some(security::test_keychain());
        #[cfg(not(any(test, feature = "test-keychain")))]
        let keychain: Option<PathBuf> = None;
        let keychain = keychain.as_deref();
        if let Some(key) = find(&account, keychain)? {
            return Ok(key);
        }
        if !create {
            return Err(Error::Keychain);
        }
        let mut key = Zeroizing::new([0; 32]);
        random(&mut *key)?;
        // Trust security, as Always Allow would. This protects a disk or backup
        // copied without the unlocked Keychain. A program running as the same
        // user outside the agent sandbox can read both the key and private file.
        let mut input = Zeroizing::new(format!(
            "add-generic-password -s \"{SERVICE}\" -a {account} -T {TOOL} -w "
        ));
        for byte in key.iter() {
            write!(input, "{byte:02x}").expect("writing to a string");
        }
        if let Some(path) = keychain {
            write!(input, " \"{}\"", path.display()).expect("writing to a string");
        }
        input.push('\n');
        let mut command = command(keychain);
        command.arg("-i");
        let output = security::run(command, Some(input.as_bytes()), security::WAIT)?
            .success("save the computer key")?;
        // The interactive program's exit status alone does not confirm the write.
        let saved =
            find(&account, keychain)?.ok_or_else(|| output.failure("save the computer key"))?;
        if *key != *saved {
            return Err(Error::Keychain);
        }
        Ok(saved)
    }

    fn command(keychain: Option<&Path>) -> Command {
        let mut command = Command::new(TOOL);
        if let Some(path) = keychain {
            let home = path.parent().expect("Keychain has a parent folder");
            command.env("HOME", home).env("CFFIXED_USER_HOME", home);
        }
        command
    }

    fn find(account: &str, keychain: Option<&Path>) -> Result<Option<Zeroizing<[u8; 32]>>, Error> {
        let mut command = command(keychain);
        command.args(["find-generic-password", "-s", SERVICE, "-a", account, "-w"]);
        command.args(keychain);
        let output = security::run(command, None, security::WAIT)?;
        // errSecItemNotFound (-25300) as an eight-bit process exit status.
        if output.status.code() == Some(44) {
            return Ok(None);
        }
        let output = output.success("read the computer key")?;
        let unreadable = || output.failure("read the computer key");
        let text = std::str::from_utf8(&output.stdout)
            .map_err(|_| unreadable())?
            .trim();
        if text.len() != 64 || !text.is_ascii() {
            return Err(unreadable());
        }
        let mut key = Zeroizing::new([0; 32]);
        for (index, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
                .map_err(|_| unreadable())?;
        }
        Ok(Some(key))
    }
}
