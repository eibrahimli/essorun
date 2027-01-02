//! The fence around an agent that has no sandbox for everything that it does.
//!
//! The whole agent runs inside, with its file tools and its commands. It can
//! change only the workspace, its folder for temporary files and the folder that
//! belongs to it ([`Own`]). It needs the internet to reach its model, so its
//! commands have it too, except those of OpenCode ([`shell_for_commands`]).
//!
//! Linux uses bubblewrap, the Mac its built-in sandbox.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::SystemTime,
};

#[cfg(target_os = "linux")]
use crate::AgentKind;
use crate::{
    AgentCommand, Error, Result, SessionLimits,
    folder::{Folder, no_folder},
    own::{self, FENCED, Own},
};

#[cfg(target_os = "linux")]
#[path = "../../workspace/src/fence/calls.rs"]
mod calls;

/// What the fence needs to know.
pub(crate) struct Plan<'a> {
    pub limits: &'a SessionLimits,
    #[cfg(target_os = "linux")]
    pub kind: AgentKind,
    pub own: &'a Own,
    /// Logins, settings and conversations of agents, and the folder in which
    /// Essorun keeps what belongs to all of them.
    pub closed: Vec<PathBuf>,
    /// Essorun's fenced state, closed to the agent.
    pub state: PathBuf,
    /// Only for tests: where the fake agent keeps its conversations.
    pub also_open: Vec<PathBuf>,
}

impl Plan<'_> {
    fn writable(&self) -> impl Iterator<Item = &PathBuf> {
        [&self.limits.workspace, &self.limits.temp]
            .into_iter()
            .chain(&self.own.folders)
            .chain(&self.also_open)
    }

    /// Hidden places outside of the open folders, and those inside of them. The
    /// second ones have to be hidden after the folders were opened.
    fn hidden(&self) -> (Vec<&PathBuf>, Vec<&PathBuf>) {
        let all = || self.limits.hidden.iter().chain(&self.closed);
        let all: BTreeSet<&PathBuf> = all().filter(|path| path.exists()).collect();
        let is_open = |path: &PathBuf| self.writable().any(|open| path.starts_with(open));
        let (inside, outside) = all.into_iter().partition(|path| is_open(path));
        (topmost(outside), topmost(inside))
    }

    fn covered(&self) -> impl Iterator<Item = PathBuf> {
        let workspace = &self.limits.workspace;
        self.own.covered.iter().map(|name| workspace.join(name))
    }
}

/// What is in a hidden folder is hidden with it, and cannot be covered once more.
/// The paths are sorted, so a folder comes before everything in it.
fn topmost(all: Vec<&PathBuf>) -> Vec<&PathBuf> {
    let mut top: Vec<&PathBuf> = Vec::new();
    for path in all {
        if !top.iter().any(|above| path.starts_with(above)) {
            top.push(path);
        }
    }
    top
}

/// Changes `command` so that it runs inside the fence. Keep the answer until the
/// agent has ended.
pub(crate) async fn around(command: &mut AgentCommand, plan: &Plan<'_>) -> Result<Covers> {
    let covers = Covers::make(plan.covered(), &plan.state.join("covers"))?;
    system::around(command, plan).await?;
    Ok(covers)
}

/// OpenCode runs each command in a shell that we can choose. This one makes a
/// second fence inside the first one, without internet and without the folders in
/// which OpenCode keeps its login, all conversations and its programs.
///
/// The Mac does not allow a sandbox inside a sandbox, so there it is `None`.
pub(crate) fn shell_for_commands(
    limits: &SessionLimits,
    own: &[PathBuf],
    folder: &Folder,
) -> Result<Option<PathBuf>> {
    system::shell_for_commands(limits, own, folder)
}

/// Folders in the workspace that the agent sees empty. They must be there before
/// the fence starts, or the agent could make one that counts. Those that we made
/// are removed again, when no other session needs them.
#[derive(Debug)]
pub(crate) struct Covers(Vec<PathBuf>);

/// How many agents need a folder, and the record of ownership if we made it.
static COVERED: Mutex<BTreeMap<PathBuf, (usize, Option<PathBuf>)>> = Mutex::new(BTreeMap::new());

fn covered() -> MutexGuard<'static, BTreeMap<PathBuf, (usize, Option<PathBuf>)>> {
    COVERED.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct Cover {
    folder: PathBuf,
    device: u64,
    inode: u64,
    created: Option<SystemTime>,
}

impl Cover {
    fn of(folder: &Folder) -> io::Result<Self> {
        let data = folder.data()?;
        Ok(Self {
            folder: folder.path.clone(),
            device: data.dev(),
            inode: data.ino(),
            created: data.created().ok(),
        })
    }

    /// The workspace, opened, and the name of the folder in it.
    fn place(folder: &Path) -> Result<(Folder, &str)> {
        match (folder.parent(), folder.file_name().and_then(OsStr::to_str)) {
            (Some(above), Some(name)) => Ok((Folder::open(above)?, name)),
            _ => Err(no_folder(folder)),
        }
    }

    fn remove(record: &Path) -> io::Result<()> {
        let cover: Self = serde_json::from_slice(&fs::read(record)?)?;
        let removed = Self::place(&cover.folder).and_then(|(workspace, name)| {
            let found = Self::of(&workspace.existing(name)?).map_err(Error::Start)?;
            if found == cover {
                workspace.remove_empty(name).map_err(Error::Start)?;
            }
            Ok(())
        });
        match removed {
            Err(Error::Start(error))
                if !matches!(
                    error.kind(),
                    ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound
                ) =>
            {
                return Err(error);
            }
            // Or something else is in its place now.
            _ => {}
        }
        fs::remove_file(record)
    }
}

/// Removes empty covers that the earlier daemon recorded before starting agents.
pub fn clean_covers(state: &Path) -> io::Result<()> {
    let records = match fs::read_dir(state.join(FENCED).join("covers")) {
        Ok(records) => records,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut result = Ok(());
    for record in records {
        let removed = record.and_then(|entry| {
            if entry.file_type()?.is_file() {
                Cover::remove(&entry.path())?;
            }
            Ok(())
        });
        if removed.is_err() {
            result = removed;
        }
    }
    result
}

impl Covers {
    fn make(folders: impl Iterator<Item = PathBuf>, records: &Path) -> Result<Self> {
        let mut covers = Self(Vec::new());
        let mut all = covered();
        for folder in folders {
            let (workspace, name) = Cover::place(&folder)?;
            // The fence covers the end of a link, and the agent could replace the
            // link itself.
            let found = workspace.inside(name).map_err(|error| match error {
                Error::Limits(_) => Error::Limits(format!(
                    "this has to be a folder, because its files could start programs \
                     without a question: {}",
                    folder.display()
                )),
                error => error,
            })?;
            let (users, record) = all.entry(folder.clone()).or_default();
            if found.is_new {
                let saved = (|| {
                    own::make(records)?;
                    let key = own::key(&folder);
                    let cover = Cover::of(&found).map_err(Error::Start)?;
                    let data = serde_json::to_string(&cover)
                        .map_err(|error| Error::Start(error.into()))?;
                    Folder::open(records)?.write(&key, &data)?;
                    Ok(records.join(key))
                })();
                match saved {
                    Ok(file) => *record = Some(file),
                    Err(error) => {
                        let _ = workspace.remove_empty(name);
                        return Err(error);
                    }
                }
            }
            *users += 1;
            covers.0.push(folder);
        }
        Ok(covers)
    }
}

impl Drop for Covers {
    fn drop(&mut self) {
        let mut all = covered();
        for folder in &self.0 {
            let Some((users, record)) = all.get_mut(folder) else {
                continue;
            };
            *users -= 1;
            if *users == 0 {
                if let Some(record) = record {
                    let _ = Cover::remove(record);
                }
                all.remove(folder);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::{
        ffi::OsString,
        fs,
        io::{ErrorKind, Write},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };

    use essorun_workspace::fence::bubblewrap;

    use super::{Plan, calls};
    use crate::{
        AgentCommand, AgentKind, Error, Result, SessionLimits, command::find_on, folder::Folder,
        own, session::text,
    };

    /// Every user of the machine can see how programs were started. So the names
    /// of the folders come in a file, which is gone before the agent starts.
    const START: &str = r#"exec 3<"$ESSORUN_FENCE/arguments" 4<"$ESSORUN_FENCE/calls" || exit 1
rm -f -- "$ESSORUN_FENCE/arguments" "$ESSORUN_FENCE/calls" && rmdir -- "$ESSORUN_FENCE"
unset ESSORUN_FENCE
exec "$0" --args 3 --seccomp 4 -- "$@""#;

    /// The sockets of other programs are in `/run` and `/tmp`, for example the
    /// one of Docker. The filter for system calls closes all others.
    const ALWAYS: &[&str] = &[
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup-try",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--size",
        "1073741824",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/run",
        "--size",
        "1073741824",
        "--tmpfs",
        "/var/tmp",
    ];

    /// These are replaced as a whole.
    const REPLACED: &[&str] = &["/tmp", "/run", "/var/tmp", "/dev", "/proc"];

    struct Arguments(Vec<OsString>);

    impl Arguments {
        fn new(always: &[&str]) -> Self {
            Self(always.iter().map(OsString::from).collect())
        }

        fn add(&mut self, option: &str, paths: &[&Path]) {
            self.0.push(option.into());
            let paths = paths.iter().map(|path| path.as_os_str().to_owned());
            self.0.extend(paths);
        }

        /// Shows an empty folder or an empty file instead.
        fn cover(&mut self, path: &Path) {
            if path.is_dir() {
                self.add("--tmpfs", &[path]);
            } else {
                self.add("--dev-bind", &[Path::new("/dev/null"), path]);
            }
        }

        fn bytes(&self) -> Vec<u8> {
            let mut all = Vec::new();
            for argument in &self.0 {
                all.extend_from_slice(argument.as_encoded_bytes());
                all.push(0);
            }
            all
        }
    }

    fn is_replaced(path: &Path) -> bool {
        REPLACED.iter().any(|folder| path.starts_with(folder))
    }

    /// On many systems the addresses of the name servers are in a file below `/run`.
    fn name_lookup() -> Option<PathBuf> {
        let file = Path::new("/etc/resolv.conf").canonicalize().ok()?;
        file.starts_with("/run").then_some(file)
    }

    fn arguments(plan: &Plan<'_>) -> Arguments {
        let mut all = Arguments::new(ALWAYS);
        if plan.kind != AgentKind::OpenCode {
            all.add("--disable-userns", &[]);
        }
        if let Some(names) = name_lookup() {
            all.add("--ro-bind", &[&names, &names]);
        }
        let (mut outside, inside) = plan.hidden();
        outside.retain(|path| !is_replaced(path));
        outside.iter().for_each(|path| all.cover(path));
        for folder in plan.writable() {
            all.add("--bind", &[folder, folder]);
        }
        // They could be in one of the folders that were opened just now, or in a
        // hidden one.
        for path in plan.limits.read_only.iter().chain(&plan.own.fixed) {
            all.add("--ro-bind", &[path, path]);
        }
        for login in &plan.own.logins {
            all.add("--bind", &[login, login]);
        }
        for login in &plan.own.read_only_logins {
            all.add("--ro-bind", &[login, login]);
        }
        inside.iter().for_each(|path| all.cover(path));
        let covered: Vec<PathBuf> = plan.covered().collect();
        covered.iter().for_each(|path| all.cover(path));
        let empty = outside.into_iter().chain(inside).chain(&covered);
        for path in empty.filter(|path| path.is_dir()) {
            all.add("--remount-ro", &[path]);
        }
        all.add("--chdir", &[&plan.limits.workspace]);
        all
    }

    pub async fn around(command: &mut AgentCommand, plan: &Plan<'_>) -> Result<()> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let bwrap = find_on(&path, "bwrap")?;
        if let Some(reason) = bubblewrap::version_problem_async(bwrap.clone()).await {
            return Err(Error::Limits(reason));
        }
        let folder = files(
            &plan.state.join("starts"),
            &[
                ("arguments", &arguments(plan).bytes()),
                ("calls", &calls::filter(false)),
            ],
        )?;
        let mut args: Vec<OsString> = vec!["-c".into(), START.into(), bwrap.into()];
        args.push(std::mem::replace(&mut command.program, "/bin/sh".into()).into());
        args.append(&mut command.args);
        command.args = args;
        command.env.push(("ESSORUN_FENCE".into(), folder.into()));
        Ok(())
    }

    /// Makes a folder that nobody else can open, with these files.
    fn files(starts: &Path, all: &[(&str, &[u8])]) -> Result<PathBuf> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        own::make(starts)?;
        loop {
            let number = NUMBER.fetch_add(1, Ordering::Relaxed);
            let folder = starts.join(format!("{}-{number}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&folder) {
                Ok(()) => {}
                // It is left from an earlier program with our number.
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(Error::Start(error)),
            }
            for (name, bytes) in all {
                let mut file = fs::OpenOptions::new();
                let file = file.write(true).create_new(true).mode(0o600);
                let written = file.open(folder.join(name));
                written
                    .and_then(|mut file| file.write_all(bytes))
                    .map_err(Error::Start)?;
            }
            return Ok(folder);
        }
    }

    pub fn shell_for_commands(
        limits: &SessionLimits,
        own: &[PathBuf],
        folder: &Folder,
    ) -> Result<Option<PathBuf>> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let (bwrap, bash) = (find_on(&path, "bwrap")?, Path::new("/bin/bash"));
        let bash = if bash.exists() {
            bash
        } else {
            Path::new("/bin/sh")
        };
        let mut all = Arguments::new(&[
            "--unshare-user",
            "--disable-userns",
            "--unshare-pid",
            "--unshare-net",
            "--die-with-parent",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
        ]);
        for folder in [&limits.workspace, &limits.temp] {
            all.add("--bind", &[folder, folder]);
        }
        for path in limits.protected_inside_workspace() {
            all.add("--ro-bind", &[path, path]);
        }
        for folder in own {
            all.add("--tmpfs", &[folder]);
            all.add("--remount-ro", &[folder]);
        }
        let list = String::from_utf8(all.bytes()).map_err(|_| {
            Error::Limits("the name of a folder has letters that are not valid".into())
        })?;
        folder.write("arguments", &list)?;
        let quoted = |path: &Path| format!("'{}'", text(path).replace('\'', r"'\''"));
        let script = format!(
            "#!/bin/sh\nexec {} --args 3 -- {} \"$@\" 3<{}\n",
            quoted(&bwrap),
            quoted(bash),
            quoted(&folder.path.join("arguments"))
        );
        folder.write_program("shell", &script)?;
        Ok(Some(folder.path.join("shell")))
    }
}

/// This was not tried on a Mac yet. Everything is forbidden that is not named, so
/// a mistake here stops the agent and does not open the fence.
#[cfg(not(target_os = "linux"))]
mod system {
    use std::{
        ffi::OsString,
        fmt::Write,
        path::{Path, PathBuf},
    };

    use super::Plan;
    use crate::{AgentCommand, Result, SessionLimits, folder::Folder};

    const ALWAYS: &str = r#"(version 1)
(deny default)
(allow process-exec)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow ipc-posix-sem)
(allow pseudo-tty)
(allow file-ioctl (subpath "/dev"))
(allow file-read*)
(allow file-write-data
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/ptmx")
  (regex #"^/dev/ttys[0-9]+$")
  (subpath "/dev/fd"))
(allow system-socket)
(allow network-outbound (remote ip "*:*"))
(allow network-bind (local ip "*:*"))
(allow network-inbound (local ip "*:*"))
(allow network-outbound (literal "/private/var/run/mDNSResponder"))
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.SystemConfiguration.configd")
  (global-name "com.apple.SystemConfiguration.DNSConfiguration")
  (global-name "com.apple.trustd.agent")
  (global-name "com.apple.TrustEvaluationAgent"))
"#;

    /// No path is written into the profile, so no sign in a path can change the
    /// rules. The last rule that fits counts.
    fn profile(plan: &Plan<'_>) -> (String, Vec<(String, PathBuf)>) {
        const HIDE: &str = "(deny file-read* file-write* (subpath $))";
        let mut text = String::from(ALWAYS);
        let mut names = Vec::new();
        let mut rule = |rule: &str, path: &Path| {
            let name = format!("PATH_{}", names.len());
            let rule = rule.replace('$', &format!("(param \"{name}\")"));
            let _ = writeln!(text, "{rule}");
            names.push((name, path.to_owned()));
        };
        let (outside, inside) = plan.hidden();
        for path in &outside {
            rule(HIDE, path);
        }
        // Programs look at every folder on the way to an open one.
        let open = || {
            plan.writable()
                .chain(&plan.own.fixed)
                .chain(&plan.own.logins)
        };
        for folder in open().flat_map(|path| path.ancestors().skip(1)) {
            rule("(allow file-read-metadata (literal $))", folder);
        }
        for folder in plan.writable() {
            rule("(allow file-read* file-write* (subpath $))", folder);
            rule("(allow network* (subpath $))", folder);
        }
        for path in plan.limits.read_only.iter().chain(&plan.own.fixed) {
            rule("(allow file-read* (subpath $))", path);
            rule("(deny file-write* (subpath $))", path);
        }
        for login in &plan.own.logins {
            rule("(allow file-read* file-write* (literal $))", login);
        }
        // This also forbids to move it. Otherwise a link could take its place, and
        // the next start would open what the link leads to.
        for path in plan.writable().chain(&plan.own.logins) {
            rule("(deny file-write-unlink (literal $))", path);
        }
        for login in &plan.own.read_only_logins {
            rule("(allow file-read* (literal $))", login);
            rule("(deny file-write* (literal $))", login);
        }
        for path in inside {
            rule(HIDE, path);
        }
        for path in plan.covered() {
            rule(HIDE, &path);
        }
        (text, names)
    }

    pub async fn around(command: &mut AgentCommand, plan: &Plan<'_>) -> Result<()> {
        let (profile, names) = profile(plan);
        let mut args: Vec<OsString> = Vec::new();
        for (name, path) in names {
            let mut pair = OsString::from(name);
            pair.push("=");
            pair.push(path);
            args.extend(["-D".into(), pair]);
        }
        args.extend(["-p".into(), profile.into()]);
        args.push(std::mem::replace(&mut command.program, "/usr/bin/sandbox-exec".into()).into());
        args.append(&mut command.args);
        command.args = args;
        Ok(())
    }

    pub fn shell_for_commands(
        _: &SessionLimits,
        _: &[PathBuf],
        _: &Folder,
    ) -> Result<Option<PathBuf>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_in_a_hidden_folder_is_covered_only_once() {
        let all = ["/a", "/a/b", "/ab", "/c/d", "/c/d/e/f"].map(PathBuf::from);
        let top = topmost(all.iter().collect());
        assert_eq!(
            top,
            ["/a", "/ab", "/c/d"]
                .map(PathBuf::from)
                .iter()
                .collect::<Vec<_>>()
        );
    }

    /// Two sessions can work in the same folder of a project.
    #[test]
    fn a_covered_folder_goes_with_the_last_session() {
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join(".agents");
        let cover =
            || Covers::make([folder.clone()].into_iter(), &place.path().join("records")).unwrap();
        let (one, two) = (cover(), cover());
        drop(one);
        assert!(folder.is_dir());
        drop(two);
        assert!(!folder.exists());
        // What the project itself has stays.
        fs::create_dir(&folder).unwrap();
        drop(cover());
        assert!(folder.is_dir());
        fs::write(folder.join("file"), "x").unwrap();
        drop(cover());
        assert!(folder.join("file").exists());
    }
}
