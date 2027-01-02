//! The Mac's own preferences and unsent drafts.

use crate::{daemon::Key, tabs::Tabs};
use essorun_blocks::look::ThemePreference;
use essorun_core::{
    api::{NewSession, QueuedFile, QueuedMessage},
    id::Id,
};
use futures::channel::oneshot;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, BufReader, BufWriter, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::mpsc,
};

const VERSION: u32 = 1;
const UNFINISHED: &str = ".memory-";

/// Reads a value that is broken as its default, so that it cannot cost the drafts.
pub(crate) fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    input: D,
) -> Result<T, D::Error> {
    let value = serde_json::Value::deserialize(input)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Look {
    Dark,
    Light,
    #[default]
    System,
}

impl From<Look> for ThemePreference {
    fn from(look: Look) -> Self {
        match look {
            Look::Dark => Self::Dark,
            Look::Light => Self::Light,
            Look::System => Self::System,
        }
    }
}

/// The place of the window on a screen, which has a lasting name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub screen: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DraftKey {
    Session(Key),
    NewSession(Id),
    Denial(Key, u64),
    Comment(Key, CommentLine),
}

/// Enough to restore a comment without saving the contents of the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentLine {
    pub path: String,
    pub number: u32,
    pub removed: bool,
    pub fingerprint: u64,
}

impl DraftKey {
    pub fn session(&self) -> Option<&Key> {
        match self {
            Self::Session(key) | Self::Denial(key, _) | Self::Comment(key, _) => Some(key),
            Self::NewSession(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Attempt {
    Message {
        id: Id,
        text: String,
        /// The daemon refuses the same id with other files.
        #[serde(default)]
        files: Vec<Id>,
        /// Whether the message may wait in the queue.
        #[serde(default)]
        queue: bool,
    },
    Start {
        machine: crate::daemon::MachineId,
        request: NewSession,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub key: DraftKey,
    pub text: String,
    #[serde(default, deserialize_with = "lenient")]
    pub attempt: Option<Attempt>,
    #[serde(default, deserialize_with = "lenient")]
    pub not_sent: bool,
    /// Files that are on the machine already, from a message that came back.
    #[serde(default, deserialize_with = "lenient")]
    pub files: Vec<QueuedFile>,
    /// The last try was for the queue.
    #[serde(default, deserialize_with = "lenient")]
    pub queue: bool,
}

/// A waiting message that the user wants back. The daemon repeats its answer to
/// the same request for one day, so this stays until the answer is here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeBack {
    pub id: Id,
    pub key: Key,
    /// What the queue showed.
    pub message: QueuedMessage,
    /// It goes into the message box. Otherwise it is put away.
    pub edit: bool,
}

/// Choices made in one new-session tab.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSessionChoices {
    pub machine: Option<crate::daemon::MachineId>,
    pub agent: Option<String>,
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
}

/// What a session was called when the app last heard of it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedSession {
    pub key: Key,
    pub title: String,
    pub project: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    #[serde(deserialize_with = "lenient")]
    pub tabs: Tabs,
    #[serde(deserialize_with = "lenient")]
    pub sessions: Vec<SavedSession>,
    #[serde(deserialize_with = "lenient")]
    pub look: Look,
    pub show_list: bool,
    pub folded: BTreeSet<String>,
    pub last_agent: String,
    pub new_projects: BTreeMap<Id, String>,
    pub new_session_choices: BTreeMap<Id, NewSessionChoices>,
    pub agent_settings: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(deserialize_with = "lenient")]
    pub window: Option<WindowPlace>,
    pub drafts: Vec<Draft>,
    #[serde(deserialize_with = "lenient")]
    pub take_backs: Vec<TakeBack>,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            tabs: Tabs::default(),
            sessions: Vec::new(),
            look: Look::System,
            show_list: true,
            folded: BTreeSet::new(),
            last_agent: "codex".into(),
            new_projects: BTreeMap::new(),
            new_session_choices: BTreeMap::new(),
            agent_settings: BTreeMap::new(),
            window: None,
            drafts: Vec::new(),
            take_backs: Vec::new(),
        }
    }
}

impl Memory {
    pub fn draft(&self, key: &DraftKey) -> Option<&Draft> {
        self.drafts.iter().find(|draft| &draft.key == key)
    }

    pub fn put_draft(&mut self, draft: Draft) {
        if let Some(index) = self.drafts.iter().position(|old| old.key == draft.key) {
            self.drafts.remove(index);
        }
        if !draft.text.is_empty() || !draft.files.is_empty() {
            self.drafts.push(draft);
        }
    }

    pub fn clear_draft(&mut self, key: &DraftKey, text: &str) {
        self.drafts
            .retain(|draft| &draft.key != key || draft.text != text);
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    memory: Memory,
}

#[derive(Serialize)]
struct SaveRef<'a> {
    version: u32,
    memory: &'a Memory,
}

/// A private folder on this device. The caller does file work off the UI thread.
pub struct Disk {
    folder: PathBuf,
    base: Option<PathBuf>,
}

impl Disk {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder, base: None }
    }

    /// Opens the desktop's private folder, even before the daemon has run.
    pub fn local(base: PathBuf) -> io::Result<Self> {
        let disk = Self {
            folder: base.join("private/app"),
            base: Some(base),
        };
        disk.prepare()?;
        Ok(disk)
    }

    fn prepare(&self) -> io::Result<()> {
        if let Some(base) = &self.base {
            private_folder(base)?;
            private_folder(&base.join("private"))?;
        }
        private_folder(&self.folder)
    }

    #[cfg(feature = "example")]
    pub fn example_path(home: &Path) -> PathBuf {
        home.join("Library")
            .join("Application Support")
            .join("Essorun Example")
    }

    /// Reads the preferences and puts an unreadable or newer file aside.
    pub fn read(&self) -> io::Result<Option<Memory>> {
        if self.folder.symlink_metadata().is_ok() {
            self.prepare()?;
        }
        self.remove_unfinished();
        let path = self.folder.join("memory.json");
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        match serde_json::from_reader::<_, Saved>(BufReader::new(file)) {
            Ok(mut saved) if saved.version == VERSION => {
                saved.memory.tabs.retain(|_| true);
                Ok(Some(saved.memory))
            }
            Err(error) if error.is_io() => Err(io::Error::other(error)),
            _ => {
                let aside = self.folder.join(format!("memory-{}.json", Id::random()));
                fs::hard_link(&path, aside)?;
                fs::remove_file(path)?;
                Ok(None)
            }
        }
    }

    /// Removes what a crash during a write has left.
    fn remove_unfinished(&self) {
        for file in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            if file.file_name().to_string_lossy().starts_with(UNFINISHED) {
                let _ = fs::remove_file(file.path());
            }
        }
    }

    pub fn write(&self, memory: &Memory) -> io::Result<()> {
        self.prepare()?;
        let temp = self.folder.join(format!("{UNFINISHED}{}", Id::random()));
        let mut writer = BufWriter::new(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)?,
        );
        let result = (|| {
            serde_json::to_writer(
                &mut writer,
                &SaveRef {
                    version: VERSION,
                    memory,
                },
            )?;
            writer.flush()?;
            writer.get_ref().sync_all()?;
            fs::rename(&temp, self.folder.join("memory.json"))
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }
}

fn private_folder(path: &Path) -> io::Result<()> {
    let why = |reason| io::Error::new(io::ErrorKind::PermissionDenied, reason);
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        }
        Err(error) => return Err(error),
    }
    let data = fs::symlink_metadata(path)?;
    if !data.is_dir() {
        return Err(why(format!("{} is not a folder.", path.display())));
    }
    if data.uid() != nix::unistd::getuid().as_raw() {
        return Err(why(format!("{} belongs to somebody else.", path.display())));
    }
    if data.mode() & 0o077 != 0 {
        return Err(why(format!(
            "Other people can open this folder. Close it with: chmod 700 \"{}\"",
            path.display()
        )));
    }
    Ok(())
}

type Order = (Memory, oneshot::Sender<io::Result<()>>);

/// Writes one memory after the other, away from the window.
#[derive(Clone)]
pub struct Writer(mpsc::Sender<Order>);

impl Writer {
    pub fn start(disk: Disk) -> io::Result<Self> {
        let (send, receive) = mpsc::channel::<Order>();
        std::thread::Builder::new()
            .name("Essorun memory".into())
            .spawn(move || {
                for (memory, done) in receive {
                    let _ = done.send(disk.write(&memory));
                }
            })?;
        Ok(Self(send))
    }

    pub fn write(&self, memory: Memory) -> impl Future<Output = io::Result<()>> + use<> {
        let (send, result) = oneshot::channel();
        let _ = self.0.send((memory, send));
        async move { result.await.map_err(io::Error::other)? }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn creates_private_daemon_folders_and_refuses_an_open_one() {
        let parent = tempfile::tempdir().unwrap();
        let base = parent.path().join("Essorun");
        let private = base.join("private");
        let disk = Disk::local(base.clone()).unwrap();
        assert_eq!(disk.folder, private.join("app"));
        for path in [&base, &private, &disk.folder] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            matches!(Disk::local(base), Err(error) if error.kind() == io::ErrorKind::PermissionDenied)
        );
        assert_eq!(
            fs::metadata(&private).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    #[test]
    fn keeps_an_unsent_draft_private_and_puts_a_newer_file_aside() {
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("preferences");
        let disk = Disk::new(folder.clone());
        let key = DraftKey::NewSession(Id::random());
        let mut memory = Memory::default();
        memory.put_draft(Draft {
            key: key.clone(),
            text: "Still mine".into(),
            attempt: None,
            not_sent: false,
            files: Vec::new(),
            queue: false,
        });
        disk.write(&memory).unwrap();
        let path = folder.join("memory.json");
        assert_eq!(
            fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            disk.read().unwrap().unwrap().draft(&key).unwrap().text,
            "Still mine"
        );
        let newer = br#"{"version":123,"memory":{}}"#;
        fs::write(&path, newer).unwrap();
        assert!(disk.read().unwrap().is_none());
        disk.write(&Memory::default()).unwrap();
        let aside = fs::read_dir(&folder)
            .unwrap()
            .map(|one| one.unwrap().path())
            .find(|other| other != &path)
            .unwrap();
        assert_eq!(fs::read(aside).unwrap(), newer);
    }

    #[test]
    fn a_file_from_before_the_queue_keeps_its_attempt_and_new_values_survive() {
        let folder = tempfile::tempdir().unwrap();
        let disk = Disk::new(folder.path().join("preferences"));
        let session = Key {
            machine: crate::daemon::MachineId("mac".into()),
            id: Id::random(),
        };
        let key = DraftKey::Session(session.clone());
        let file = QueuedFile {
            id: Id::random(),
            info: essorun_core::api::FileInfo {
                name: "form.pdf".into(),
                kind: essorun_core::api::FileKind::File,
                size: 12,
            },
        };
        let attempt = |files, queue| Attempt::Message {
            id: session.id.clone(),
            text: "Still mine".into(),
            files,
            queue,
        };
        let mut memory = Memory::default();
        memory.put_draft(Draft {
            key: key.clone(),
            text: "Still mine".into(),
            attempt: Some(attempt(vec![file.id.clone()], true)),
            not_sent: false,
            files: vec![file.clone()],
            queue: true,
        });
        memory.take_backs.push(TakeBack {
            id: Id::random(),
            key: session.clone(),
            message: QueuedMessage {
                id: Id::random(),
                text: "On its way back".into(),
                files: vec![file],
                added: essorun_core::api::Moment(1),
            },
            edit: true,
        });
        disk.write(&memory).unwrap();
        let read = disk.read().unwrap().unwrap();
        assert_eq!(read.drafts, memory.drafts);
        assert_eq!(read.take_backs, memory.take_backs);

        let path = disk.folder.join("memory.json");
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let without = |old: &mut serde_json::Value, place: &str, names: &[&str]| {
            let place = old.pointer_mut(place).unwrap().as_object_mut().unwrap();
            for name in names {
                place.remove(*name).expect("a new value");
            }
        };
        without(&mut old, "/memory", &["take_backs"]);
        without(&mut old, "/memory/drafts/0", &["files", "queue"]);
        without(
            &mut old,
            "/memory/drafts/0/attempt/Message",
            &["files", "queue"],
        );
        fs::write(&path, old.to_string()).unwrap();
        let read = disk.read().unwrap().unwrap();
        let draft = read.draft(&key).unwrap();
        assert_eq!(draft.attempt, Some(attempt(Vec::new(), false)));
        assert!(draft.files.is_empty() && !draft.queue);
        assert!(read.take_backs.is_empty());
    }

    #[test]
    fn broken_values_and_an_unfinished_write_do_not_cost_the_drafts() {
        let folder = tempfile::tempdir().unwrap();
        let disk = Disk::new(folder.path().join("preferences"));
        let key = DraftKey::NewSession(Id::random());
        let mut memory = Memory {
            tabs: Tabs::single(vec![crate::tabs::Tab::Look], 0),
            ..Memory::default()
        };
        memory.put_draft(Draft {
            key: key.clone(),
            text: "Still mine".into(),
            attempt: None,
            not_sent: false,
            files: Vec::new(),
            queue: false,
        });
        disk.write(&memory).unwrap();
        let path = disk.folder.join("memory.json");
        let good: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut old = good.clone();
        old.pointer_mut("/memory/drafts/0")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("not_sent");
        fs::write(&path, old.to_string()).unwrap();
        let read = disk.read().unwrap().unwrap();
        assert_eq!(read.draft(&key).unwrap().text, "Still mine");
        assert!(!read.draft(&key).unwrap().not_sent);
        let unfinished = disk.folder.join(".memory-1");
        for (place, tabs_stay) in [
            ("/memory/tabs/tree/part/selected", true),
            ("/memory/tabs/tree", false),
            ("/memory/look", true),
            ("/memory/window", true),
            ("/memory/drafts/0/attempt", true),
        ] {
            let mut broken = good.clone();
            *broken.pointer_mut(place).unwrap() = serde_json::json!(-1);
            fs::write(&path, broken.to_string()).unwrap();
            fs::write(&unfinished, "{").unwrap();
            let read = disk.read().unwrap().expect(place);
            assert_eq!(read.draft(&key).unwrap().text, "Still mine", "{place}");
            assert_eq!(read.tabs == memory.tabs, tabs_stay, "{place}");
            assert!(!unfinished.exists());
        }
    }
}
