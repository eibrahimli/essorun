//! The Mac's own preferences and unsent drafts.

use crate::{
    daemon::{Key, MachineId},
    job_words,
    tabs::{Tab, Tabs},
};
use essorun_blocks::look::ThemePreference;
use essorun_core::{
    api::{JobResult, JobSettings, Moment, NewSession, QueuedFile, QueuedMessage},
    id::Id,
    permission::Permission,
    schedule::{Day, Repeat, Schedule, Wrong},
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

/// Reads a list without the values that are broken.
fn lenient_list<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    input: D,
) -> Result<Vec<T>, D::Error> {
    let values: Vec<serde_json::Value> = lenient(input)?;
    let values = values.into_iter();
    Ok(values
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect())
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

/// The form of a job that is not added yet, or the changes to one.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobDraftKey {
    New(Id),
    Edit(Key),
}

impl JobDraftKey {
    pub fn tab(&self) -> Tab {
        match self {
            Self::New(id) => Tab::NewJob(id.clone()),
            Self::Edit(key) => Tab::EditJob(key.clone()),
        }
    }

    pub fn of(tab: &Tab) -> Option<Self> {
        match tab {
            Tab::NewJob(id) => Some(Self::New(id.clone())),
            Tab::EditJob(key) => Some(Self::Edit(key.clone())),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Repeats {
    Once,
    Daily,
    #[default]
    Days,
    Hours,
}

/// When a job runs, as the user wrote it. All four kinds keep their fields, so
/// nothing is lost when the user looks at another kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct When {
    #[serde(deserialize_with = "lenient")]
    pub repeats: Repeats,
    /// Written as `2026-12-24`.
    pub date: String,
    /// Written as `07:15`.
    pub time: String,
    #[serde(deserialize_with = "lenient_list")]
    pub days: Vec<Day>,
    /// The number of hours.
    pub every: String,
    /// The hours of the job that is edited, and since when they are counted.
    #[serde(deserialize_with = "lenient")]
    pub since: Option<(u8, Moment)>,
    /// The zone of the job that is edited. A new job takes the one of this Mac.
    pub zone: Option<String>,
}

impl Default for When {
    fn default() -> Self {
        Self {
            repeats: Repeats::default(),
            date: String::new(),
            time: "07:15".into(),
            days: vec![Day::Mon, Day::Tue, Day::Wed, Day::Thu, Day::Fri],
            every: "6".into(),
            since: None,
            zone: None,
        }
    }
}

impl When {
    /// What the daemon gets, or what is wrong with it. `home` is the zone of the Mac.
    /// A time that is already over is not wrong here, because an edit can keep it.
    pub fn schedule(&self, now: Moment, home: Option<&str>) -> Result<Schedule, Wrong> {
        let time = || self.time.trim().parse();
        let repeat = match self.repeats {
            Repeats::Once => Repeat::Once {
                date: self.date.trim().into(),
                time: time()?,
            },
            Repeats::Daily => Repeat::Daily { time: time()? },
            Repeats::Days => Repeat::Days {
                days: self.days.clone(),
                time: time()?,
            },
            Repeats::Hours => {
                let every = self.every.trim().parse().map_err(|_| Wrong::Hours)?;
                // Other changes to a job must not move its hours.
                let same = self.since.filter(|(hours, _)| *hours == every);
                let start = same.map_or(now, |(_, start)| start);
                Repeat::Hours { every, start }
            }
        };
        let zone = self.zone.as_deref().or(home).unwrap_or_default().into();
        let schedule = Schedule { repeat, zone };
        match schedule.check(now) {
            Err(Wrong::Over) | Ok(()) => Ok(schedule),
            Err(wrong) => Err(wrong),
        }
    }
}

impl From<&Schedule> for When {
    fn from(schedule: &Schedule) -> Self {
        let mut when = Self {
            zone: Some(schedule.zone.clone()),
            ..Self::default()
        };
        match &schedule.repeat {
            Repeat::Once { date, time } => {
                when.repeats = Repeats::Once;
                when.date = date.clone();
                when.time = time.to_string();
            }
            Repeat::Daily { time } => {
                when.repeats = Repeats::Daily;
                when.time = time.to_string();
            }
            Repeat::Days { days, time } => {
                when.days = days.clone();
                when.time = time.to_string();
            }
            Repeat::Hours { every, start } => {
                when.repeats = Repeats::Hours;
                when.every = every.to_string();
                when.since = Some((*every, *start));
            }
        }
        when
    }
}

/// Everything that the form of a job holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct JobForm {
    pub task: String,
    /// Empty until the user writes one. [`JobForm::job_name`] then makes one.
    pub name: String,
    pub project: Option<String>,
    /// The machine, the agent and its settings.
    #[serde(deserialize_with = "lenient")]
    pub choices: NewSessionChoices,
    /// The mode that the user chose for each agent, so that none gets it from
    /// another one.
    #[serde(deserialize_with = "lenient")]
    pub permissions: BTreeMap<String, Permission>,
    #[serde(deserialize_with = "lenient")]
    pub when: When,
    /// `None` until the user decides.
    #[serde(deserialize_with = "lenient")]
    pub check: Option<bool>,
    #[serde(deserialize_with = "lenient")]
    pub pull_request: bool,
}

impl JobForm {
    pub fn of(machine: &MachineId, job: &JobSettings) -> Self {
        Self {
            task: job.message.clone(),
            name: job.name.clone(),
            project: Some(job.project.clone()),
            choices: NewSessionChoices {
                machine: Some(machine.clone()),
                agent: Some(job.agent.clone()),
                settings: BTreeMap::from([(job.agent.clone(), job.settings.clone())]),
            },
            permissions: (job.permission.iter())
                .map(|mode| (job.agent.clone(), *mode))
                .collect(),
            when: (&job.schedule).into(),
            check: Some(job.check),
            pull_request: job.result == JobResult::PullRequest,
        }
    }

    pub fn job_name(&self) -> String {
        match self.name.trim() {
            "" => job_words::name_from(&self.task),
            name => name.into(),
        }
    }

    pub fn result(&self) -> JobResult {
        if self.pull_request {
            JobResult::PullRequest
        } else {
            JobResult::Commit
        }
    }
}

/// A request for a job that may have arrived. The id of a new job is made for
/// this one request, so the daemon adds it only once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobAttempt {
    pub machine: MachineId,
    pub job: JobSettings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobDraft {
    pub key: JobDraftKey,
    pub form: JobForm,
    /// The settings of the job when the user began to change them.
    #[serde(default, deserialize_with = "lenient")]
    pub began: Option<JobSettings>,
    #[serde(default, deserialize_with = "lenient")]
    pub attempt: Option<JobAttempt>,
    #[serde(default, deserialize_with = "lenient")]
    pub not_sent: bool,
}

impl JobDraft {
    /// Whether the user has changed nothing in the form.
    pub fn is_untouched(&self) -> bool {
        match (&self.key, &self.began) {
            (JobDraftKey::Edit(key), Some(began)) => self.form == JobForm::of(&key.machine, began),
            (JobDraftKey::Edit(_), None) => false,
            (JobDraftKey::New(_), _) => {
                let project = self.form.project.clone();
                self.form
                    == JobForm {
                        project,
                        ..JobForm::default()
                    }
            }
        }
    }
}

/// A click on **Run now** without an answer. A second try has the same run id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunAttempt {
    pub job: Key,
    pub run: Id,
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
    #[serde(deserialize_with = "lenient_list")]
    pub job_drafts: Vec<JobDraft>,
    #[serde(deserialize_with = "lenient_list")]
    pub run_attempts: Vec<RunAttempt>,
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
            job_drafts: Vec::new(),
            run_attempts: Vec::new(),
        }
    }
}

impl Memory {
    pub fn draft(&self, key: &DraftKey) -> Option<&Draft> {
        self.drafts.iter().find(|draft| &draft.key == key)
    }

    pub fn job_draft(&self, key: &JobDraftKey) -> Option<&JobDraft> {
        self.job_drafts.iter().find(|draft| &draft.key == key)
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
    fn a_form_from_before_the_permission_modes_keeps_its_text() {
        let old = r#"{"task":"Look.","name":"Nightly","pull_request":true}"#;
        let form: JobForm = serde_json::from_str(old).unwrap();
        assert_eq!(
            (form.task.as_str(), form.name.as_str()),
            ("Look.", "Nightly")
        );
        assert!(form.permissions.is_empty());
        // A mode that this version does not know costs only the modes.
        let new = r#"{"task":"Look.","permissions":{"codex":"somehow-new"}}"#;
        let form: JobForm = serde_json::from_str(new).unwrap();
        assert_eq!(form.task, "Look.");
        assert!(form.permissions.is_empty());
        let form = JobForm {
            permissions: [("codex".into(), Permission::FullAccess)].into(),
            ..form
        };
        let text = serde_json::to_string(&form).unwrap();
        assert_eq!(serde_json::from_str::<JobForm>(&text).unwrap(), form);
    }

    fn job(repeat: Repeat) -> JobSettings {
        JobSettings {
            id: Id::random(),
            name: "Nightly".into(),
            project: "shop".into(),
            agent: "codex".into(),
            message: "Run the tests.".into(),
            settings: BTreeMap::from([("model".into(), "gpt-6.2".into())]),
            schedule: Schedule {
                repeat,
                zone: "Europe/Berlin".into(),
            },
            result: JobResult::PullRequest,
            check: true,
            permission: None,
        }
    }

    #[test]
    fn a_form_gives_back_the_schedule_that_it_was_made_from() {
        let time = "04:00".parse().unwrap();
        let now = Moment(1_798_000_000_000);
        for repeat in [
            Repeat::Once {
                date: "2026-01-01".into(),
                time,
            },
            Repeat::Daily { time },
            Repeat::Days {
                days: vec![Day::Sun, Day::Mon],
                time,
            },
            Repeat::Hours {
                every: 6,
                start: Moment(7),
            },
        ] {
            let job = job(repeat);
            let form = JobForm::of(&MachineId("mac".into()), &job);
            let schedule = form.when.schedule(now, Some("Asia/Baku")).unwrap();
            assert_eq!(schedule, job.schedule);
            assert_eq!(form.job_name(), "Nightly");
            assert_eq!(form.result(), job.result);
        }
        let mut when = When {
            repeats: Repeats::Hours,
            since: Some((6, Moment(7))),
            ..When::default()
        };
        when.every = "8".into();
        let Repeat::Hours { every, start } = when.schedule(now, Some("UTC")).unwrap().repeat else {
            panic!("hours");
        };
        assert_eq!((every, start), (8, now));
        for (change, wrong) in [
            (
                (|when: &mut When| when.every = "x".into()) as fn(&mut When),
                Wrong::Hours,
            ),
            (|when| when.every = "25".into(), Wrong::Hours),
            (
                |when| {
                    when.repeats = Repeats::Days;
                    when.days.clear();
                },
                Wrong::NoDays,
            ),
            (|when| when.time = "7:15".into(), Wrong::Clock),
        ] {
            change(&mut when);
            assert_eq!(when.schedule(now, Some("UTC")), Err(wrong));
        }
        assert!(matches!(
            When::default().schedule(now, None),
            Err(Wrong::Zone(_))
        ));
    }

    #[test]
    fn the_form_of_a_job_survives_and_a_broken_one_costs_only_its_broken_part() {
        let folder = tempfile::tempdir().unwrap();
        let disk = Disk::new(folder.path().join("preferences"));
        let machine = MachineId("mac".into());
        let job = job(Repeat::Hours {
            every: 6,
            start: Moment(7),
        });
        let key = Key {
            machine: machine.clone(),
            id: job.id.clone(),
        };
        let mut form = JobForm::of(&machine, &job);
        form.task = "Half a tho".into();
        form.when.time = "7:".into();
        let drafts = vec![
            JobDraft {
                key: JobDraftKey::New(Id::random()),
                form: form.clone(),
                began: None,
                attempt: None,
                not_sent: true,
            },
            JobDraft {
                key: JobDraftKey::Edit(key.clone()),
                form,
                began: Some(job.clone()),
                attempt: Some(JobAttempt {
                    machine,
                    job: job.clone(),
                }),
                not_sent: false,
            },
        ];
        let memory = Memory {
            job_drafts: drafts.clone(),
            run_attempts: vec![RunAttempt {
                job: key,
                run: Id::random(),
            }],
            ..Memory::default()
        };
        disk.write(&memory).unwrap();
        let read = disk.read().unwrap().unwrap();
        assert_eq!(read.job_drafts, drafts);
        assert_eq!(read.run_attempts, memory.run_attempts);

        let path = disk.folder.join("memory.json");
        let good: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut broken = good.clone();
        for place in ["form/when", "form/choices", "began", "attempt"] {
            let place = format!("/memory/job_drafts/1/{place}");
            *broken.pointer_mut(&place).unwrap() = serde_json::json!(-1);
        }
        *broken.pointer_mut("/memory/run_attempts/0").unwrap() = serde_json::json!("x");
        fs::write(&path, broken.to_string()).unwrap();
        let read = disk.read().unwrap().unwrap();
        assert_eq!(read.job_drafts[0], drafts[0]);
        assert_eq!(read.job_drafts[1].form.task, "Half a tho");
        assert_eq!(read.job_drafts[1].form.when, When::default());
        assert!(read.run_attempts.is_empty());

        let mut old = good;
        let memory = old.pointer_mut("/memory").unwrap().as_object_mut().unwrap();
        memory.remove("job_drafts").unwrap();
        memory.remove("run_attempts").unwrap();
        fs::write(&path, old.to_string()).unwrap();
        assert!(disk.read().unwrap().unwrap().job_drafts.is_empty());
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
